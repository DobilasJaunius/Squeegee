//! The plain parts of the settings pages: switches and lists that are nothing but a value in the registry, and links.
//! What needs more than that is in more.rs.

#[derive(PartialEq, Debug)]
pub enum Line {
    Head(&'static str),
    Text(&'static str),
    Link(&'static str, &'static str), // name, what it opens: a page of ours, or anything the shell can start
    Button(&'static str, &'static str),
    /// Label, key, value (or several with | between, that always change together), what off and on are, what counts if nothing is written.
    Switch(&'static str, &'static str, &'static str, [u32; 2], u32),
    Pick(&'static str, &'static str, &'static str, &'static [(&'static str, u32)], u32),
    Range(&'static str, &'static str, &'static str, (i32, i32), i32),
}
use Line::*;

macro_rules! cv { ($k:literal) => { concat!(r"HKCU\Software\Microsoft\Windows\CurrentVersion\", $k) } }

const PUSH: &str = cv!(r"Notifications\Settings");
const TIPS: &str = cv!("ContentDeliveryManager");
const ADVANCED: &str = cv!(r"Explorer\Advanced");
const ICONS: &str = cv!(r"Explorer\HideDesktopIcons\NewStartPanel");
const TOUCH: &str = r"HKCU\Software\Microsoft\TabletTip\1.7";
const INPUT: &str = r"HKCU\Software\Microsoft\Input\Settings";
const CAPTION: &str = cv!("ClosedCaptioning");
const DVR: &str = cv!("GameDVR");
const VIDEO: &str = cv!("VideoSettings");
const ZOOM: &str = r"HKCU\Software\Microsoft\ScreenMagnifier";
const NARRATOR: &str = r"HKCU\Software\Microsoft\Narrator";
const SEARCH: &str = cv!("SearchSettings");
const UPDATE: &str = r"HKLM\SOFTWARE\Microsoft\WindowsUpdate\UX\Settings";

const ON: [u32; 2] = [0, 1];
const OFF: [u32; 2] = [1, 0]; // for values that say what is hidden or forbidden
const SHADES: &[(&str, u32)] = &[("Default", 0), ("White", 1), ("Black", 2), ("Red", 3), ("Green", 4), ("Blue", 5), ("Yellow", 6), ("Magenta", 7), ("Cyan", 8)];
const CLEAR: &[(&str, u32)] = &[("Default", 0), ("Opaque", 1), ("Translucent", 2), ("Semitransparent", 3), ("Transparent", 4)];
const HOURS: &[(&str, u32)] = &[("0:00", 0), ("1:00", 1), ("2:00", 2), ("3:00", 3), ("4:00", 4), ("5:00", 5), ("6:00", 6), ("7:00", 7), ("8:00", 8), ("9:00", 9), ("10:00", 10), ("11:00", 11),
    ("12:00", 12), ("13:00", 13), ("14:00", 14), ("15:00", 15), ("16:00", 16), ("17:00", 17), ("18:00", 18), ("19:00", 19), ("20:00", 20), ("21:00", 21), ("22:00", 22), ("23:00", 23)];

/// Every page that has any. A change under HKLM asks for permission, and can only be one of the values written here.
pub fn lines(id: &str) -> &'static [Line] {
    match id {
        "notifications" => &[Head("Notifications"),
            Switch("Get notifications from apps and other senders", cv!("PushNotifications"), "ToastEnabled", ON, 1),
            Switch("Show notifications on the lock screen", PUSH, "NOC_GLOBAL_SETTING_ALLOW_TOASTS_ABOVE_LOCK", ON, 1),
            Switch("Show reminders and incoming VoIP calls on the lock screen", PUSH, "NOC_GLOBAL_SETTING_ALLOW_CRITICAL_TOASTS_ABOVE_LOCK", ON, 1),
            Switch("Allow notifications to play sounds", PUSH, "NOC_GLOBAL_SETTING_ALLOW_NOTIFICATION_SOUND", ON, 1),
            Switch("Show the welcome page of Windows after updates", TIPS, "SubscribedContent-310093Enabled", ON, 1),
            Switch("Remind me to finish setting up this PC", cv!("UserProfileEngagement"), "ScoobeSystemSettingEnabled", ON, 1),
            Switch("Tips and suggestions while using Windows", TIPS, "SubscribedContent-338389Enabled", ON, 1)],
        "project" => &[Head("Projecting to this PC"), Text("Shows the screen of another PC or a phone here. This needs the \u{201C}Wireless Display\u{201D} optional feature."),
            Link("Optional features", "optionalfeatures")],
        "typing" => &[Head("Spelling"), Switch("Autocorrect misspelled words", TOUCH, "EnableAutocorrection", ON, 1), Switch("Highlight misspelled words", TOUCH, "EnableSpellchecking", ON, 1),
            Head("Touch keyboard"), Switch("Show text suggestions as I type on the software keyboard", TOUCH, "EnableTextPrediction", ON, 1),
            Switch("Add a space after I choose a text suggestion", TOUCH, "EnablePredictionSpaceInsertion", ON, 1), Switch("Add a period after I double-tap the Spacebar", TOUCH, "EnableDoubleTapSpace", ON, 1),
            Head("Hardware keyboard"), Switch("Show text suggestions as I type", INPUT, "EnableHwkbTextPrediction", ON, 0), Switch("Autocorrect misspelled words I type", INPUT, "EnableHwkbAutocorrection", ON, 0),
            Head("Multilingual text suggestions"), Switch("Show text suggestions based on the recognized languages you're typing in", INPUT, "MultilingualEnabled", ON, 0)],
        "usb" => &[Switch("Notify me if there are issues connecting to USB devices", r"HKCU\Software\Microsoft\Shell\USB", "NotifyOnUsbErrors", ON, 1),
            Switch("Notify me if this PC is charging slowly over USB", r"HKCU\Software\Microsoft\Shell\USB", "NotifyOnWeakCharger", ON, 1)],
        "mobile-devices" => &[Text("Link your phone to this PC, so you can text from it, see its photos and use its apps here."),
            Switch("Phone Link", cv!("Mobility"), "PhoneLinkEnabled", ON, 0), Switch("Allow this PC to access your mobile devices", cv!("Mobility"), "CrossDeviceEnabled", ON, 0),
            Button("Open Phone Link", "ms-phone:")],
        "themes" => &[Head("Desktop icon settings"), Switch("Computer", ICONS, "{20D04FE0-3AEA-1069-A2D8-08002B30309D}", OFF, 1), Switch("User's files", ICONS, "{59031a47-3f72-44a7-89c5-5595fe6b30ee}", OFF, 1),
            Switch("Network", ICONS, "{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}", OFF, 1), Switch("Recycle Bin", ICONS, "{645FF040-5081-101B-9F08-00AA002F954E}", OFF, 0),
            Switch("Control Panel", ICONS, "{5399E694-6CE5-4D6C-8FCE-1D8870FDCBA0}", OFF, 1)],
        "personalization-start" => &[Text("These are for the Start menu of Windows, which you see while Squeegee is off."),
            Pick("Layout", ADVANCED, "Start_Layout", &[("Default", 0), ("More pins", 1), ("More recommendations", 2)], 0),
            Switch("Show recently added apps", cv!("Start"), "ShowRecentList", ON, 1), Switch("Show most used apps", cv!("Start"), "ShowFrequentList", ON, 0),
            Switch("Show suggestions occasionally in Start", ADVANCED, "Start_IrisRecommendations", ON, 1),
            Switch("Show recently opened items in Start, Jump Lists, and File Explorer", ADVANCED, "Start_TrackDocs", ON, 1),
            Switch("Show account-related notifications occasionally in Start", ADVANCED, "Start_AccountNotifications", ON, 1),
            Link("Squeegee's own Start menu and Windows key", "squeegee-behavior")],
        "taskbar" => &[Text("These are for the taskbar of Windows, which you see while Squeegee is off."), Link("Settings of the Squeegee dock", "squeegee"),
            Pick("Taskbar alignment", ADVANCED, "TaskbarAl", &[("Left", 0), ("Center", 1)], 1),
            Pick("Combine taskbar buttons", ADVANCED, "TaskbarGlomLevel", &[("Always, hide labels", 0), ("When taskbar is full", 1), ("Never", 2)], 0),
            Pick("Search", cv!("Search"), "SearchboxTaskbarMode", &[("Hidden", 0), ("Search icon", 1), ("Search box", 2), ("Search icon and label", 3)], 2),
            Switch("Show Task View button", ADVANCED, "ShowTaskViewButton", ON, 1), Switch("Show badges on taskbar buttons", ADVANCED, "TaskbarBadges", ON, 1), Switch("Show flashing on taskbar apps", ADVANCED, "TaskbarFlashing", ON, 1),
            Switch("Select the far corner of the taskbar to show the desktop", ADVANCED, "TaskbarSd", ON, 1),
            Head("Multiple displays"), Switch("Show taskbar on all displays", ADVANCED, "MMTaskbarEnabled", ON, 0),
            Pick("Show taskbar buttons on", ADVANCED, "MMTaskbarMode", &[("All taskbars", 0), ("Main taskbar and taskbar where window is open", 1), ("Taskbar where window is open", 2)], 0)],
        "appsforwebsites" => &[Text("Associated websites can be opened by an app or a browser. None of your apps has opened a website this way so far."),
            Button("See which apps can", "ms-settings:appsforwebsites")],
        "videoplayback" => &[Text("For apps that play video with the player that is part of Windows."),
            Switch("Play streaming HDR video", VIDEO, "EnableHDRForPlayback", ON, 0), Switch("Improve the picture of videos, if the hardware can", VIDEO, "EnableAutoEnhanceDuringPlayback", ON, 0),
            Switch("Play video in a lower resolution to save data", VIDEO, "AllowLowResolution", ON, 0)],
        "optionalfeatures" => &[Text("Parts of Windows that you can add or take away. Windows asks for permission."), Button("Turn Windows features on or off", "optionalfeatures.exe"),
            Text("Languages, fonts, Wireless Display and other features that are downloaded:"), Button("Add a feature", "ms-settings:optionalfeatures")],
        "signinoptions" => &[Head("Require sign-in"),
            Pick("Ask for the password again after a break", r"HKCU\Control Panel\Desktop", "DelayLockInterval", &[("Every time", 0), ("1 minute", 60), ("3 minutes", 180), ("5 minutes", 300), ("15 minutes", 900), ("Never", u32::MAX)], 0),
            Head("Dynamic lock"), Text("Locks the PC when a paired device, such as your phone, goes out of reach."),
            Switch("Lock this PC when I walk away", r"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon", "EnableGoodbye", ON, 0),
            Head("Restart apps"), Switch("Reopen apps after signing in that were open when I signed out", r"HKCU\Software\Microsoft\Windows NT\CurrentVersion\Winlogon", "RestartApps", ON, 0)],
        "sync" => &[Text("Windows 11 made this part of Windows Backup, which saves your settings, apps and folders to your Microsoft account. Only Windows itself can switch it."),
            Button("Choose what to back up", "ms-settings:backup")],
        "gaming-gamebar" => &[Text("Records games and has chat and sound controls. The Windows logo key + G opens it."),
            Switch("Open Xbox Game Bar using this button on a controller", r"HKCU\Software\Microsoft\GameBar", "UseNexusForGamebarEnabled", ON, 1), Button("Open Xbox Game Bar", "ms-gamebar:")],
        "gaming-gamedvr" => &[Head("Recording"), Switch("Let Xbox Game Bar record games and take screenshots", DVR, "AppCaptureEnabled", ON, 1),
            Switch("Record in the background while I'm playing a game", DVR, "HistoricalCaptureEnabled", ON, 0), Text("Lets you save what just happened. It may slow games down."),
            Pick("Record the last", DVR, "HistoricalBufferLength", &[("15 seconds", 15), ("30 seconds", 30), ("1 minute", 60), ("3 minutes", 180), ("5 minutes", 300), ("10 minutes", 600)], 30),
            Head("Recorded audio"), Switch("Record audio when I record a game", DVR, "AudioCaptureEnabled", ON, 1), Switch("Turn on microphone when I record", DVR, "MicrophoneCaptureEnabled", ON, 0),
            Head("Recorded video"), Pick("Video frame rate", DVR, "VideoEncodingFrameRateMode", &[("30 fps", 0), ("60 fps", 1)], 0),
            Pick("Video quality", DVR, "VideoEncodingBitrateMode", &[("Standard", 1), ("High", 2)], 1), Switch("Capture mouse cursor when recording a game", DVR, "CursorCaptureEnabled", ON, 1)],
        "easeofaccess-magnifier" => &[Head("Use Magnifier"), Button("Start Magnifier", "magnify.exe"), Text("Magnifier opens in its own window. The Windows logo key and + zooms in, the Windows logo key + Esc turns it off."),
            Pick("Change zoom increments", ZOOM, "ZoomIncrement", &[("5%", 5), ("10%", 10), ("25%", 25), ("50%", 50), ("100%", 100), ("150%", 150), ("200%", 200), ("400%", 400)], 100),
            Pick("Choose a view", ZOOM, "MagnificationMode", &[("Docked", 1), ("Full screen", 2), ("Lens", 3)], 2),
            Switch("Invert colors", ZOOM, "Invert", ON, 0), Switch("Smooth edges of images and text", ZOOM, "UseBitmapSmoothing", ON, 1),
            Head("Have Magnifier follow my"), Switch("Mouse pointer", ZOOM, "FollowMouse", ON, 1), Switch("Keyboard focus", ZOOM, "FollowFocus", ON, 0), Switch("Text cursor", ZOOM, "FollowCaret", ON, 0)],
        "easeofaccess-narrator" => &[Head("Use Narrator"), Text("Reads aloud what is on the screen. The Windows logo key + Ctrl + Enter turns it on and off."), Button("Start Narrator", "narrator.exe"),
            Switch("Allow the shortcut key to start Narrator", r"HKCU\Software\Microsoft\Narrator\NoRoam", "WinEnterLaunchEnabled", ON, 1),
            Head("Personalize Narrator's voice"), Range("Change voice speed", NARRATOR, "SpeechSpeed", (0, 20), 10), Range("Change voice pitch", NARRATOR, "SpeechPitch", (0, 20), 10)],
        "easeofaccess-closedcaptioning" => &[Head("Live captions"), Text("Shows what is being said in any sound on this PC. The Windows logo key + Ctrl + L turns it on and off."), Button("Start live captions", "LiveCaptions.exe"),
            Head("Change how captions look"), Pick("Caption color", CAPTION, "CaptionColor", SHADES, 0), Pick("Caption transparency", CAPTION, "CaptionOpacity", CLEAR, 0),
            Pick("Caption style", CAPTION, "CaptionFontStyle", &[("Default", 0), ("Mono Serif", 1), ("Proportional Serif", 2), ("Mono Sans Serif", 3), ("Proportional Sans Serif", 4), ("Casual", 5), ("Cursive", 6), ("Small Caps", 7)], 0),
            Pick("Caption size", CAPTION, "CaptionSize", &[("Default", 0), ("50%", 1), ("100%", 2), ("150%", 3), ("200%", 4)], 0),
            Pick("Caption effects", CAPTION, "CaptionEdgeEffect", &[("Default", 0), ("None", 1), ("Raised", 2), ("Depressed", 3), ("Uniform", 4), ("Drop Shadow", 5)], 0),
            Head("Change caption background"), Pick("Background color", CAPTION, "BackgroundColor", SHADES, 0), Pick("Background transparency", CAPTION, "BackgroundOpacity", CLEAR, 0),
            Head("Dim window content"), Pick("Window color", CAPTION, "RegionColor", SHADES, 0), Pick("Window transparency", CAPTION, "RegionOpacity", CLEAR, 0)],
        "easeofaccess-speechrecognition" => &[Head("Dictate text instead of typing"), Text("The Windows logo key + H starts dictation in any text box."),
            Head("Control this PC with your voice"), Button("Start voice access", "VoiceAccess.exe"), Link("Online speech recognition", "privacy-speech")],
        "search-permissions" => &[Head("SafeSearch"), Text("Keeps web results out of the search preview when they may not be suitable for children."),
            Pick("If I choose to preview web results", SEARCH, "SafeSearchMode", &[("Strict: filter out adult text, images and videos", 2), ("Moderate: filter adult images and videos only", 1), ("Off: don't filter adult content", 0)], 1),
            Head("Cloud content search"), Switch("Microsoft account", SEARCH, "IsMSACloudSearchEnabled", ON, 1), Switch("Work or School account", SEARCH, "IsAADCloudSearchEnabled", ON, 1),
            Head("History"), Switch("Search history on this device", SEARCH, "IsDeviceSearchHistoryEnabled", ON, 1), Link("Search history of my Microsoft account", "https://account.microsoft.com/privacy")],
        "privacy" => &[Head("Change privacy options"),
            Switch("Let apps recognize me by an advertising ID to choose ads", cv!("AdvertisingInfo"), "Enabled", ON, 1),
            Switch("Let websites see the list of my languages", r"HKCU\Control Panel\International\User Profile", "HttpAcceptLanguageOptOut", OFF, 0),
            Switch("Remember which apps I start, for better search results", ADVANCED, "Start_TrackProgs", ON, 1),
            Switch("Show me suggested content in the Settings app", TIPS, "SubscribedContent-338393Enabled|SubscribedContent-353694Enabled|SubscribedContent-353696Enabled", ON, 1)],
        "privacy-speech" => &[Head("Online speech recognition"), Text("Sends your voice to Microsoft to turn it into text, for dictation and for apps that use it."),
            Switch("Online speech recognition", r"HKCU\Software\Microsoft\Speech_OneCore\Settings\OnlineSpeechPrivacy", "HasAccepted", ON, 0)],
        "privacy-feedback" => &[Head("Diagnostic data"), Text("What your PC tells Microsoft about itself. Windows asks for permission to change this one."),
            Pick("Diagnostic data", r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\DataCollection", "AllowTelemetry", &[("As little as this edition allows", 0), ("Required", 1), ("Optional", 3)], 1),
            Switch("Improve inking and typing", r"HKCU\Software\Microsoft\Input\TIPC", "Enabled", ON, 0),
            Switch("Let Microsoft use diagnostic data for tips and ads", cv!("Privacy"), "TailoredExperiencesWithDiagnosticDataEnabled", ON, 1),
            Head("Feedback frequency"), Switch("Windows may ask for my feedback", r"HKCU\Software\Microsoft\Siuf\Rules", "NumberOfSIUFInPeriod", ON, 1)],
        "privacy-activityhistory" => &[Text("Windows 11 no longer sends your activity to Microsoft. What your account collected before is kept online, where you can clear it."),
            Button("Manage my activity data", "https://account.microsoft.com/privacy"), Link("Activity history on this device", "ms-settings:privacy-activityhistory")],
        "windowsupdate" => &[Head("Active hours"), Text("Windows won't restart by itself between these. Windows asks for permission to change them."),
            Pick("Start", UPDATE, "ActiveHoursStart", HOURS, 8), Pick("End", UPDATE, "ActiveHoursEnd", HOURS, 17)],
        "delivery-optimization" => &[Text("Delivery Optimization gets you Windows and Store updates quickly and reliably, also from other PCs. Windows doesn't tell other programs whether it is on, so this switch stays in its own page."),
            Button("Open Delivery Optimization", "ms-settings:delivery-optimization")],
        "backup" => &[Head("Back up using File History"), Text("Keeps copies of your files on another drive, to get back what was lost or changed by mistake."), Button("File History", "control.exe /name Microsoft.FileHistory"),
            Head("Looking for an older backup?"), Text("Backups made with the old tool from Windows 7 can still be opened."), Link("Go to Backup and Restore (Windows 7)", "sdclt.exe"),
            Head("Back up to your account"), Text("Keeps your folders, apps and settings with your Microsoft account."), Link("Windows Backup", "ms-settings:backup")],
        "findmydevice" => &[Text("Finds and locks a lost PC over your Microsoft account. It uses the location of this PC."),
            Button("See where my devices are", "https://account.microsoft.com/devices"), Link("Turn it on or off", "ms-settings:findmydevice"), Link("Location settings", "privacy-location")],
        "developers" => &[Head("Developer Mode"), Text("Install apps from any source, including loose files. Windows asks for permission."),
            Switch("Developer Mode", r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock", "AllowDevelopmentWithoutDevLicense", ON, 0),
            Head("File Explorer"), Switch("Show file extensions", ADVANCED, "HideFileExt", OFF, 1), Switch("Show hidden files", ADVANCED, "Hidden", [2, 1], 2), Switch("Show protected system files", ADVANCED, "ShowSuperHidden", ON, 0),
            Switch("Show full path in title bar", cv!(r"Explorer\CabinetState"), "FullPath", ON, 0), Switch("Show empty drives", ADVANCED, "HideDrivesWithNoMedia", OFF, 1),
            Head("Taskbar and terminal"), Switch("End task by right-clicking an app on the taskbar of Windows", cv!(r"Explorer\Advanced\TaskbarDeveloperSettings"), "TaskbarEndTask", ON, 0),
            Pick("Sudo: run programs as administrator from a terminal", r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Sudo", "Enabled", &[("Off", 0), ("In a new window", 1), ("With input closed", 2), ("Inline", 3)], 0)],
        "windowsinsider" => &[Text("Join the Windows Insider Program to get preview builds of Windows and provide feedback to help make Windows better. Joining needs your Microsoft account, so it happens in the page of Windows."),
            Button("Get started", "ms-settings:windowsinsider")],
        _ => &[],
    }
}
