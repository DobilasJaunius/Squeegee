//! Wi-Fi and its networks, Bluetooth, and what is playing. Windows answers slowly here, so all of it runs on a thread of its own.
use crate::glass::Image;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Media::Control::*;
use windows::Networking::Connectivity::NetworkInformation;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::WiFi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::WinRT::CreateStreamOverRandomAccessStream;
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, Result};

#[derive(Clone, Default)]
pub struct State {
    pub wifi: Option<bool>, // None: no such radio
    pub bluetooth: Option<bool>,
    pub media: Option<Media>,
    pub online: Option<String>, // name of the connection in use
    pub networks: Option<Vec<Network>>, // None: Windows does not tell
    pub airplane: Option<bool>,
    pub join: Option<(String, Joining)>, // the network being joined, or that just failed
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Joining {
    Busy,
    Failed,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Network {
    pub name: String,
    pub quality: u32, // 0 to 100
    pub secure: bool,
    pub connected: bool,
    pub profile: Option<String>, // saved, so it can be joined with one click
    pub kind: (i32, i32), // how it is locked: authentication and cipher, in the numbers Windows uses
}

impl Network {
    /// Words for a profile. None for company networks, which want a user name or a certificate.
    fn lock(&self) -> Option<(&'static str, &'static str)> {
        let cipher = if self.kind.1 == 2 { "TKIP" } else { "AES" };
        match self.kind.0 {
            _ if !self.secure => Some(("open", "none")),
            4 => Some(("WPAPSK", cipher)),
            7 => Some(("WPA2PSK", cipher)),
            9 => Some(("WPA3SAE", "AES")),
            _ => None,
        }
    }

    pub fn can_join(&self) -> bool {
        self.lock().is_some()
    }
}

#[derive(Clone)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub cover: Option<Arc<Image>>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Job {
    Read,
    Join(Network, Option<String>), // with a password for one that is not saved
    Leave,
    Wifi(bool),
    Bluetooth(bool),
    Airplane(bool),
    Previous,
    PlayPause,
    Next,
}

pub static STATE: Mutex<State> = Mutex::new(State { wifi: None, bluetooth: None, media: None, online: None, networks: Some(vec![]), airplane: None, join: None });
/// Positions the user has just put a switch in: Wi-Fi, Bluetooth, airplane mode, playing.
static WANTED: Mutex<[Option<(bool, Instant)>; 4]> = Mutex::new([None; 4]);
static NETWORK: AtomicBool = AtomicBool::new(false); // the network panel is open
static SOUND: AtomicBool = AtomicBool::new(false); // the sound panel is open
const COVER: u32 = 128;

/// Windows needs a moment to follow a switch and reports the old position until then. So show what the user wanted
/// until Windows agrees, or until it clearly will not.
fn settle(read: Option<bool>, wanted: &mut Option<(bool, Instant)>) -> Option<bool> {
    match *wanted {
        Some((on, since)) if read.is_some() && read != Some(on) && since.elapsed().as_secs() < 5 => Some(on),
        _ => {
            *wanted = None;
            read
        }
    }
}

/// Airplane mode, straight from Windows. Takes a moment.
pub fn flying() -> Option<bool> {
    unsafe { _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
    airplane(None)
}

pub fn state() -> State {
    STATE.lock().unwrap().clone()
}

/// Keeps reading what the open panel shows.
pub fn watch(network: bool, sound: bool) {
    NETWORK.store(network, Relaxed);
    SOUND.store(sound, Relaxed);
    if network || sound {
        ask(Job::Read);
    }
}

/// Never waits. The panel is told when there is something new.
pub fn ask(job: Job) {
    static JOBS: OnceLock<Sender<Job>> = OnceLock::new();
    {
        // show the switch in its new position at once
        let (mut s, mut wanted) = (STATE.lock().unwrap(), WANTED.lock().unwrap());
        let mut flip = |i: usize, r: &mut Option<bool>, on| if r.is_some() {
            *r = Some(on);
            wanted[i] = Some((on, Instant::now()));
        };
        match &job {
            Job::Wifi(on) => flip(0, &mut s.wifi, *on),
            Job::Bluetooth(on) => flip(1, &mut s.bluetooth, *on),
            Job::Airplane(on) => {
                flip(2, &mut s.airplane, *on);
                if *on {
                    flip(0, &mut s.wifi, false);
                    flip(1, &mut s.bluetooth, false);
                } else {
                    wanted[0] = None; // Windows brings back what was on before
                    wanted[1] = None;
                }
            }
            Job::PlayPause => if let Some(m) = &mut s.media {
                m.playing = !m.playing;
                wanted[3] = Some((m.playing, Instant::now()));
            },
            Job::Join(n, _) => s.join = Some((n.name.clone(), Joining::Busy)),
            _ => {}
        }
    }
    _ = JOBS.get_or_init(|| {
        let (send, jobs) = channel();
        std::thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            loop {
                // while the panel is open, look again every second
                let job = if NETWORK.load(Relaxed) || SOUND.load(Relaxed) {
                    match jobs.recv_timeout(Duration::from_secs(1)) {
                        Err(RecvTimeoutError::Timeout) => Ok(Job::Read),
                        other => other,
                    }
                } else {
                    jobs.recv().map_err(|_| RecvTimeoutError::Disconnected)
                };
                let Ok(job) = job else { return };
                _ = run(job);
                read();
                crate::panel::poke();
            }
        });
        send
    }).send(job);
}

fn session() -> Result<GlobalSystemMediaTransportControlsSession> {
    GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.join()?.GetCurrentSession()
}

fn set_radios(on: bool, wanted: &[RadioKind]) -> Result<()> {
    Radio::RequestAccessAsync()?.join()?;
    for r in &Radio::GetRadiosAsync()?.join()? {
        if wanted.contains(&r.Kind()?) {
            r.SetStateAsync(if on { RadioState::On } else { RadioState::Off })?.join()?;
        }
    }
    Ok(())
}

fn run(job: Job) -> Result<()> {
    match job {
        Job::Read => {}
        // can take many seconds, and the switches should keep working meanwhile
        Job::Join(n, password) => _ = std::thread::spawn(move || {
            let done = join(&n, password.as_deref());
            {
                let mut s = STATE.lock().unwrap();
                if s.join.as_ref().is_some_and(|j| j.0 == n.name) {
                    s.join = (!done).then(|| (n.name.clone(), Joining::Failed));
                }
                if done && let Some(list) = &mut s.networks {
                    list.iter_mut().for_each(|o| o.connected = o.name == n.name); // the next reading may take a second
                }
            }
            crate::panel::poke();
            ask(Job::Read);
        }),
        Job::Leave => _ = wlan(|h, card| unsafe { WlanDisconnect(h, card, None) }),
        Job::Wifi(on) => set_radios(on, &[RadioKind::WiFi])?,
        Job::Bluetooth(on) => set_radios(on, &[RadioKind::Bluetooth])?,
        Job::Airplane(on) => _ = airplane(Some(on)),
        Job::Previous => _ = session()?.TrySkipPreviousAsync()?.join()?,
        Job::PlayPause => _ = session()?.TryTogglePlayPauseAsync()?.join()?,
        Job::Next => _ = session()?.TrySkipNextAsync()?.join()?,
    }
    Ok(())
}

/// The real airplane mode, which remembers what was on before. Reads it, after setting it if asked to.
/// Windows has no public call for this. This is the one its own quick settings use.
fn airplane(set: Option<bool>) -> Option<bool> {
    const MANAGER: GUID = GUID::from_u128(0x581333f6_28db_41be_bc7a_ff201f12f3f6);
    const IMANAGER: GUID = GUID::from_u128(0xdb3afbfb_08e6_46c6_aa70_bf9a34c30ab7);
    type Get = unsafe extern "system" fn(*mut core::ffi::c_void, *mut i32, *mut i32, *mut i32) -> HRESULT;
    type Set = unsafe extern "system" fn(*mut core::ffi::c_void, i32) -> HRESULT;
    unsafe {
        let any: IUnknown = CoCreateInstance(&MANAGER, None, CLSCTX_ALL).ok()?;
        let mut p = std::ptr::null_mut();
        if any.query(&IMANAGER, &mut p).is_err() || p.is_null() {
            return None;
        }
        let _release = IUnknown::from_raw(p);
        let table = *(p as *const *const usize);
        if let Some(on) = set {
            _ = std::mem::transmute::<usize, Set>(*table.add(6))(p, !on as i32); // it counts radios allowed as 1
        }
        let (mut radios, mut b, mut why) = (1, 0, 0);
        std::mem::transmute::<usize, Get>(*table.add(5))(p, &mut radios, &mut b, &mut why).ok().ok()?;
        Some(radios == 0)
    }
}

fn escape(t: &str) -> String {
    t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}

/// What Windows wants to know to save a network.
fn profile(n: &Network, password: &str) -> Option<String> {
    let (auth, cipher) = n.lock()?;
    let hex: String = n.name.bytes().map(|b| format!("{b:02X}")).collect();
    let key = if n.secure {
        format!("<sharedKey><keyType>passPhrase</keyType><protected>false</protected><keyMaterial>{}</keyMaterial></sharedKey>", escape(password))
    } else { String::new() };
    let name = escape(&n.name);
    Some(format!("<?xml version=\"1.0\"?><WLANProfile xmlns=\"http://www.microsoft.com/networking/WLAN/profile/v1\"><name>{name}</name>\
        <SSIDConfig><SSID><hex>{hex}</hex><name>{name}</name></SSID></SSIDConfig><connectionType>ESS</connectionType>\
        <connectionMode>auto</connectionMode><MSM><security><authEncryption><authentication>{auth}</authentication>\
        <encryption>{cipher}</encryption><useOneX>false</useOneX></authEncryption>{key}</security></MSM></WLANProfile>"))
}

/// Joins a network and waits for the outcome. A profile made for it goes away again if that fails.
fn join(n: &Network, password: Option<&str>) -> bool {
    unsafe extern "system" fn heard(data: *mut L2_NOTIFICATION_DATA, to: *mut core::ffi::c_void) {
        unsafe {
            let (d, to) = (&*data, &*(to as *const Sender<u32>));
            if d.NotificationSource == WLAN_NOTIFICATION_SOURCE_ACM && d.NotificationCode == wlan_notification_acm_connection_complete.0 as u32 && !d.pData.is_null() {
                _ = to.send((*(d.pData as *const WLAN_CONNECTION_NOTIFICATION_DATA)).wlanReasonCode);
            }
        }
    }
    let (send, outcome) = channel::<u32>();
    let send = Box::new(send); // has to outlive the listening
    wlan(|h, card| unsafe {
        let new = n.profile.is_none() || password.is_some();
        let name = HSTRING::from(n.profile.as_ref().filter(|_| !new).unwrap_or(&n.name));
        if new {
            let Some(xml) = profile(n, password.unwrap_or_default()) else { return false };
            let (xml, mut why) = (HSTRING::from(xml), 0);
            let mut save = |flags| WlanSetProfile(h, card, flags, &xml, None, true, None, &mut why);
            if save(0) != 0 && save(WLAN_PROFILE_USER) != 0 {
                return false;
            }
        }
        WlanRegisterNotification(h, WLAN_NOTIFICATION_SOURCE_ACM, false, Some(heard), Some(&*send as *const _ as _), None, None);
        let how = WLAN_CONNECTION_PARAMETERS { wlanConnectionMode: wlan_connection_mode_profile, strProfile: PCWSTR(name.as_ptr()),
            dot11BssType: dot11_BSS_type_any, ..Default::default() };
        let done = WlanConnect(h, card, &how, None) == 0 && outcome.recv_timeout(Duration::from_secs(25)) == Ok(0);
        WlanRegisterNotification(h, WLAN_NOTIFICATION_SOURCE_NONE, false, None, None, None, None); // waits for a call in progress
        if !done && new {
            WlanDeleteProfile(h, card, &name, None);
        }
        done
    }).unwrap_or(false)
}

/// Runs `f` with the first Wi-Fi card.
fn wlan<T>(f: impl FnOnce(HANDLE, &GUID) -> T) -> Option<T> {
    unsafe {
        let (mut version, mut h, mut cards) = (0, HANDLE::default(), std::ptr::null_mut());
        if WlanOpenHandle(2, None, &mut version, &mut h) != 0 {
            return None;
        }
        let mut out = None;
        if WlanEnumInterfaces(h, None, &mut cards) == 0 && !cards.is_null() {
            if (*cards).dwNumberOfItems > 0 {
                out = Some(f(h, &(*cards).InterfaceInfo[0].InterfaceGuid));
            }
            WlanFreeMemory(cards as _);
        }
        WlanCloseHandle(h, None);
        out
    }
}

fn networks() -> Option<Vec<Network>> {
    let mut v = wlan(|h, card| unsafe {
        let mut list = std::ptr::null_mut();
        if WlanGetAvailableNetworkList(h, card, 0, None, &mut list) != 0 || list.is_null() {
            return None; // access denied while location is switched off
        }
        let first = &raw const (*list).Network as *const WLAN_AVAILABLE_NETWORK;
        let v = (0..(*list).dwNumberOfItems as usize).map(|i| {
            let n = &*first.add(i);
            let end = n.strProfileName.iter().position(|c| *c == 0).unwrap_or(0);
            Network {
                name: String::from_utf8_lossy(&n.dot11Ssid.ucSSID[..n.dot11Ssid.uSSIDLength.min(32) as usize]).into_owned(),
                quality: n.wlanSignalQuality,
                secure: n.bSecurityEnabled.as_bool(),
                connected: n.dwFlags & WLAN_AVAILABLE_NETWORK_CONNECTED != 0,
                profile: (end > 0).then(|| String::from_utf16_lossy(&n.strProfileName[..end])),
                kind: (n.dot11DefaultAuthAlgorithm.0, n.dot11DefaultCipherAlgorithm.0),
            }
        }).collect();
        WlanFreeMemory(list as _);
        Some(v)
    }).flatten()?;
    tidy(&mut v);
    Some(v)
}

/// Connected first, then saved, then by strength. Windows lists saved networks twice.
fn tidy(v: &mut Vec<Network>) {
    v.retain(|n| !n.name.is_empty());
    v.sort_by_key(|n| (!n.connected, n.profile.is_none(), std::cmp::Reverse(n.quality)));
    let mut seen = vec![];
    v.retain(|n| {
        let new = !seen.contains(&n.name);
        seen.push(n.name.clone());
        new
    });
}

fn read() {
    thread_local!(static SCANNED: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) });
    let (network, sound) = (NETWORK.load(Relaxed), SOUND.load(Relaxed));
    if network && SCANNED.get().is_none_or(|t| t.elapsed().as_secs() > 15) {
        SCANNED.set(Some(Instant::now()));
        wlan(|h, card| unsafe { WlanScan(h, card, None, None, None) });
    }
    let radios = || -> Result<(Option<bool>, Option<bool>)> {
        let mut found = (None, None);
        for r in &Radio::GetRadiosAsync()?.join()? {
            let on = r.State()? == RadioState::On;
            match r.Kind()? {
                RadioKind::WiFi => found.0 = Some(on),
                RadioKind::Bluetooth => found.1 = Some(on),
                _ => {}
            }
        }
        Ok(found)
    };
    let old = state().media;
    let media = || -> Result<Media> {
        let s = session()?;
        let p = s.TryGetMediaPropertiesAsync()?.join()?;
        let (title, artist) = (p.Title()?.to_string_lossy(), p.Artist()?.to_string_lossy());
        let playing = s.GetPlaybackInfo()?.PlaybackStatus()? == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
        // the picture often comes later than the title, so keep asking until there is one
        let same = old.filter(|o| o.title == title && o.cover.is_some()).and_then(|o| o.cover);
        let load = || -> Result<Image> {
            let stream: IStream = unsafe { CreateStreamOverRandomAccessStream(&p.Thumbnail()?.OpenReadAsync()?.join()?)? };
            let mut img = crate::win::picture(&stream, COVER)?;
            img.round_corners(COVER as f32 * 0.16);
            Ok(img)
        };
        let cover = same.or_else(|| load().ok().map(Arc::new));
        Ok(Media { title, artist, playing, cover })
    };
    let mut new = state();
    if network {
        new.airplane = airplane(None);
        (new.wifi, new.bluetooth) = radios().unwrap_or_default();
        new.networks = if new.wifi == Some(true) { networks() } else { Some(vec![]) };
        new.online = NetworkInformation::GetInternetConnectionProfile().and_then(|p| p.ProfileName()).ok().map(|n| n.to_string_lossy());
    }
    if sound {
        new.media = media().ok().filter(|m| !m.title.is_empty());
    }
    let (mut s, mut wanted) = (STATE.lock().unwrap(), WANTED.lock().unwrap());
    new.join = s.join.clone(); // may have changed while we were reading
    if network {
        new.wifi = settle(new.wifi, &mut wanted[0]);
        new.bluetooth = settle(new.bluetooth, &mut wanted[1]);
        new.airplane = settle(new.airplane, &mut wanted[2]);
    }
    if let Some(m) = &mut new.media {
        m.playing = settle(Some(m.playing), &mut wanted[3]).unwrap();
    }
    *s = new;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_networks_are_listed_once_and_first() {
        let n = |name: &str, quality, connected, saved: bool| Network { name: name.into(), quality, secure: true, connected, profile: saved.then(|| name.into()), kind: (7, 4) };
        let mut v = vec![n("Cafe", 90, false, false), n("Home", 60, false, false), n("Home", 60, true, true), n("", 99, false, false), n("Work", 20, false, true)];
        tidy(&mut v);
        assert_eq!(v.iter().map(|n| n.name.as_str()).collect::<Vec<_>>(), ["Home", "Work", "Cafe"]);
        assert!(v[0].connected);
    }

    #[test]
    fn a_switch_stays_where_it_was_put_until_windows_follows() {
        let mut w = Some((true, Instant::now()));
        assert_eq!(settle(Some(false), &mut w), Some(true)); // Windows is still behind
        assert_eq!(settle(Some(true), &mut w), Some(true));
        assert_eq!(settle(Some(false), &mut w), Some(false)); // followed once, so this is a real change
        let mut w = Instant::now().checked_sub(Duration::from_secs(9)).map(|t| (true, t));
        assert_eq!(settle(Some(false), &mut w), Some(false)); // it refused
    }

    #[test]
    fn profiles_are_safe_xml_and_company_networks_are_left_out() {
        let mut n = Network { name: "A&B <x>".into(), quality: 1, secure: true, connected: false, profile: None, kind: (7, 4) };
        let x = profile(&n, "p\"<&>w").unwrap();
        assert!(x.contains("<name>A&amp;B &lt;x&gt;</name>") && x.contains("<hex>412642203C783E</hex>"));
        assert!(x.contains("<keyMaterial>p&quot;&lt;&amp;&gt;w</keyMaterial>") && x.contains("WPA2PSK"));
        n.kind = (6, 4);
        assert!(profile(&n, "x").is_none());
        n.secure = false;
        assert!(!profile(&n, "").unwrap().contains("sharedKey"));
    }
}
