//! Bluetooth devices: the ones you have, the ones nearby, connecting and pairing. Looks around only while the list is shown.
use crate::win;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};
use windows::Devices::Bluetooth::{BluetoothCacheMode, BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::*;
use windows::Foundation::{IPropertyValue, TypedEventHandler};
use windows::Win32::Devices::Bluetooth::{BLUETOOTH_FIND_RADIO_PARAMS, BluetoothFindFirstRadio, BluetoothFindRadioClose};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_ContainerId;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::*;
use windows::Win32::System::Com::{StructuredStorage::PropVariantToGUID, *};
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::{Array, GUID, HSTRING, Interface, Result};

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Device {
    pub address: String,
    pub name: String,
    pub glyph: char,
    pub paired: bool,
    pub connected: bool,
    pub battery: Option<u8>,
}

/// What is being done with one device, or how that went.
#[derive(Clone, PartialEq, Debug)]
pub enum Doing {
    Connecting,
    Disconnecting,
    Pairing,
    Removing,
    Compare(String), // is this number shown there too?
    Type(String),    // this has to be typed on the device
    WantsPin,
    Failed(&'static str),
}

impl Doing {
    pub fn busy(&self) -> bool {
        !matches!(self, Doing::Failed(_))
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum Job {
    Connect(String),
    Disconnect(String),
    Remove(String),
    Answer(Option<String>), // to a question while pairing: the PIN, anything for yes, or None for no
}

const CONNECTED: &str = "System.Devices.Aep.IsConnected";
const PAIRED: &str = "System.Devices.Aep.IsPaired";
const ADDRESS: &str = "System.Devices.Aep.DeviceAddress";
const CATEGORY: &str = "System.Devices.Aep.Category";
const CONTAINER: &str = "System.Devices.Aep.ContainerId";
const BATTERY: &str = "{104EA319-6EE2-4701-BD47-8DDBF425BBE5} 2";
/// Every Bluetooth device, the older kind and Low Energy.
const ALL: &str = "System.Devices.Aep.ProtocolId:=\"{e0cbf06c-cd8b-4647-bb8a-263b43f0f974}\" OR System.Devices.Aep.ProtocolId:=\"{bb7bb05e-5972-42b5-94fc-76eaa7084d49}\"";

#[derive(Default)]
struct State {
    found: HashMap<String, DeviceInformation>, // by Windows' id; a device can have one for each kind of radio
    list: Vec<Device>,
    battery: HashMap<String, u8>,
    doing: Option<(String, Doing)>,
    answer: Option<Sender<Option<String>>>,
    watcher: Option<DeviceWatcher>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static LOOKING: AtomicBool = AtomicBool::new(false);

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(STATE.lock().unwrap().get_or_insert_default())
}

pub fn list() -> Vec<Device> {
    with(|s| s.list.clone())
}

pub fn doing() -> Option<(String, Doing)> {
    with(|s| s.doing.clone())
}

pub fn looking() -> bool {
    LOOKING.load(Relaxed)
}

fn property(d: &DeviceInformation, name: &str) -> Option<IPropertyValue> {
    d.Properties().ok()?.Lookup(&HSTRING::from(name)).ok()?.cast().ok()
}

fn yes(d: &DeviceInformation, name: &str) -> bool {
    property(d, name).and_then(|v| v.GetBoolean().ok()).unwrap_or(false)
}

fn address(d: &DeviceInformation) -> String {
    property(d, ADDRESS).and_then(|v| v.GetString().ok()).map(|s| s.to_string_lossy()).unwrap_or_default()
}

/// Several words like "Audio.Headphone", from which we take the first one we have a picture for.
fn glyph(category: &str) -> char {
    const KNOWN: [(&str, char); 12] = [("headphone", '\u{E7F6}'), ("headset", '\u{E95B}'), ("speaker", '\u{E7F5}'), ("mouse", '\u{E962}'),
        ("keyboard", '\u{E765}'), ("gam", '\u{E7FC}'), ("phone", '\u{E8EA}'), ("television", '\u{E7F4}'), ("display", '\u{E7F4}'),
        ("computer", '\u{E977}'), ("printer", '\u{E749}'), ("audio", '\u{E7F5}')];
    let c = category.to_lowercase();
    KNOWN.iter().find(|k| c.contains(k.0)).map_or('\u{E702}', |k| k.1)
}

/// One line for each device: with a name, connected first, then your own, then what is nearby.
fn tidy(all: Vec<Device>) -> Vec<Device> {
    let mut v: Vec<Device> = vec![];
    for d in all.into_iter().filter(|d| !d.name.trim().is_empty()) {
        // the same thing on both kinds of radio; nearby ones may even hide behind a made-up second address
        match v.iter_mut().find(|o| o.address == d.address || (o.name == d.name && !(o.paired && d.paired))) {
            Some(o) => {
                let glyph = if o.glyph == '\u{E702}' { d.glyph } else { o.glyph };
                if (d.connected, d.paired) > (o.connected, o.paired) {
                    *o = d;
                }
                o.glyph = glyph;
            }
            None => v.push(d),
        }
    }
    v.sort_by_cached_key(|d| (!d.connected, !d.paired, d.name.to_lowercase(), d.address.clone()));
    v
}

fn renew(s: &mut State) -> bool {
    let mut all: Vec<(String, Device)> = s.found.iter().map(|(id, d)| {
        let address = address(d);
        let mut words = Array::<HSTRING>::new();
        _ = property(d, CATEGORY).map(|v| v.GetStringArray(&mut words));
        let words: Vec<String> = words.iter().map(|w| w.to_string_lossy()).collect();
        (id.clone(), Device {
            name: d.Name().unwrap_or_default().to_string_lossy(), glyph: glyph(&words.join(" ")), battery: s.battery.get(&address).copied(),
            paired: yes(d, PAIRED), connected: yes(d, CONNECTED), address,
        })
    }).collect();
    all.sort_by(|a, b| a.0.cmp(&b.0)); // a map has no order, and rows must not jump about
    let new = tidy(all.into_iter().map(|a| a.1).collect());
    let changed = new != s.list;
    s.list = new;
    changed
}

/// Starts or stops looking for devices.
pub fn watch(on: bool) {
    if on == with(|s| s.watcher.is_some()) {
        return;
    }
    if !on {
        LOOKING.store(false, Relaxed);
        if let Some(w) = with(|s| s.watcher.take()) {
            _ = w.Stop();
        }
        with(|s| if s.doing.as_ref().is_some_and(|d| !d.1.busy()) { s.doing = None });
        return;
    }
    let start = || -> Result<DeviceWatcher> {
        let extra: Vec<HSTRING> = [CONNECTED, PAIRED, ADDRESS, CATEGORY, CONTAINER].iter().map(|p| HSTRING::from(*p)).collect();
        let extra: windows_collections::IIterable<HSTRING> = extra.into();
        let w = DeviceInformation::CreateWatcherWithKindAqsFilterAndAdditionalProperties(&HSTRING::from(ALL), &extra, DeviceInformationKind::AssociationEndpoint)?;
        let news = |changed: bool| if changed { crate::panel::poke() };
        w.Added(&TypedEventHandler::<DeviceWatcher, DeviceInformation>::new(move |_, d| {
            if let Some(d) = d.as_ref() {
                let id = d.Id()?.to_string_lossy();
                news(with(|s| {
                    s.found.insert(id, d.clone());
                    renew(s)
                }));
            }
            Ok(())
        }))?;
        w.Updated(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, u| {
            if let Some(u) = u.as_ref() {
                let id = u.Id()?.to_string_lossy();
                news(with(|s| {
                    _ = s.found.get(&id).map(|d| d.Update(u));
                    renew(s)
                }));
            }
            Ok(())
        }))?;
        w.Removed(&TypedEventHandler::<DeviceWatcher, DeviceInformationUpdate>::new(move |_, u| {
            if let Some(u) = u.as_ref() {
                let id = u.Id()?.to_string_lossy();
                news(with(|s| {
                    s.found.remove(&id);
                    renew(s)
                }));
            }
            Ok(())
        }))?;
        w.EnumerationCompleted(&TypedEventHandler::new(move |_, _| {
            LOOKING.store(false, Relaxed);
            news(true);
            Ok(())
        }))?;
        w.Start()?;
        Ok(w)
    };
    with(|s| {
        s.found.clear(); // `list` still shows what was there last time
        s.doing = s.doing.take().filter(|d| d.1.busy());
    });
    LOOKING.store(true, Relaxed);
    match start() {
        Ok(w) => with(|s| s.watcher = Some(w)),
        Err(_) => LOOKING.store(false, Relaxed),
    }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(700)); // your own devices are reported within that
        read_batteries();
    });
}

/// Headsets and the like tell Windows how full they are, and it keeps that with one of their many entries.
fn read_batteries() {
    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
    let on: Vec<(String, GUID)> = with(|s| s.found.values().filter(|d| yes(d, CONNECTED)).filter_map(|d| Some((address(d), container(d)?))).collect());
    for (address, id) in on {
        let read = || -> Result<Option<u8>> {
            let extra: windows_collections::IIterable<HSTRING> = vec![HSTRING::from(BATTERY)].into();
            let filter = HSTRING::from(format!("System.Devices.ContainerId:=\"{{{id:?}}}\""));
            let parts = DeviceInformation::FindAllAsyncWithKindAqsFilterAndAdditionalProperties(&filter, &extra, DeviceInformationKind::Device)?.join()?;
            Ok(parts.into_iter().find_map(|d| property(&d, BATTERY)?.GetUInt8().ok()).filter(|b| *b <= 100))
        };
        if let Ok(Some(b)) = read() {
            if with(|s| {
                s.battery.insert(address, b);
                renew(s)
            }) {
                crate::panel::poke();
            }
        }
    }
}

fn container(d: &DeviceInformation) -> Option<GUID> {
    property(d, CONTAINER)?.GetGuid().ok()
}

fn set(address: &str, doing: Option<Doing>) {
    with(|s| s.doing = doing.map(|d| (address.into(), d)));
    crate::panel::poke();
}

/// Never waits. The panel is told how it goes.
pub fn ask(job: Job) {
    let (address, doing) = match &job {
        Job::Answer(a) => {
            if let Some(to) = with(|s| s.answer.take()) {
                _ = to.send(a.clone());
            }
            return;
        }
        Job::Connect(a) if list().iter().any(|d| d.address == *a && d.paired) => (a.clone(), Doing::Connecting),
        Job::Connect(a) => (a.clone(), Doing::Pairing),
        Job::Disconnect(a) => (a.clone(), Doing::Disconnecting),
        Job::Remove(a) => (a.clone(), Doing::Removing),
    };
    if with(|s| s.doing.as_ref().is_some_and(|d| d.1.busy())) {
        return; // one at a time
    }
    set(&address, Some(doing.clone()));
    std::thread::spawn(move || {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let ids: Vec<DeviceInformation> = with(|s| s.found.values().filter(|d| self::address(d) == address).cloned().collect());
        let done = match doing {
            Doing::Pairing => pair(&address, &ids).and_then(|()| {
                set(&address, Some(Doing::Connecting));
                _ = connect(&address, &ids); // many connect by themselves after pairing, others only when they are used
                Ok(())
            }),
            Doing::Connecting => connect(&address, &ids),
            Doing::Disconnecting => {
                disconnect(&address, &ids);
                wait(&address, false, 6).then_some(()).ok_or("It stayed connected")
            }
            _ => {
                let gone = ids.iter().filter(|d| yes(d, PAIRED)).all(|d| d.Pairing().and_then(|p| p.UnpairAsync()).and_then(|a| a.join()).and_then(|r| r.Status())
                    .is_ok_and(|s| s == DeviceUnpairingResultStatus::Unpaired || s == DeviceUnpairingResultStatus::AlreadyUnpaired));
                gone.then_some(()).ok_or("Windows couldn\u{2019}t remove it")
            }
        };
        set(&address, done.err().map(Doing::Failed));
        read_batteries();
    });
}

/// Waits until a device is connected, or no longer is.
fn wait(address: &str, on: bool, seconds: u64) -> bool {
    let from = Instant::now();
    loop {
        // asks the device entries and not `list`, which stands still when the panel gets closed
        let now = connected(address);
        if now == on || from.elapsed().as_secs() >= seconds {
            return now == on;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn number(address: &str) -> Option<u64> {
    u64::from_str_radix(&address.replace(':', ""), 16).ok()
}

fn connected(address: &str) -> bool {
    use windows::Devices::Bluetooth::BluetoothConnectionStatus as Is;
    let Some(n) = number(address) else { return false };
    let classic = || BluetoothDevice::FromBluetoothAddressAsync(n)?.join()?.ConnectionStatus();
    let low = || BluetoothLEDevice::FromBluetoothAddressAsync(n)?.join()?.ConnectionStatus();
    classic().is_ok_and(|s| s == Is::Connected) || low().is_ok_and(|s| s == Is::Connected)
}

/// Asks the sound driver of a headset or speaker to connect or disconnect, as the Windows settings do. False if it has none.
fn sound(ids: &[DeviceInformation], on: bool) -> bool {
    let mine: Vec<GUID> = ids.iter().filter_map(container).collect();
    let ask = || -> Result<bool> {
        let mut any = false;
        unsafe {
            let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let ends = all.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATEMASK_ALL))?;
            for i in 0..ends.GetCount()? {
                let one = || -> Result<()> {
                    let end = ends.Item(i)?;
                    let id = PropVariantToGUID(&end.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_ContainerId)?)?;
                    if !mine.contains(&id) {
                        return Err(windows::core::Error::empty());
                    }
                    let wire = end.Activate::<IDeviceTopology>(CLSCTX_ALL, None)?.GetConnector(0)?.GetDeviceIdConnectedTo()?;
                    let driver = all.GetDevice(&HSTRING::from(win::take(wire)))?.Activate::<IKsControl>(CLSCTX_ALL, None)?;
                    let what = if on { KSPROPERTY_ONESHOT_RECONNECT } else { KSPROPERTY_ONESHOT_DISCONNECT };
                    let what = KSIDENTIFIER { Anonymous: KSIDENTIFIER_0 { Anonymous: KSIDENTIFIER_0_0 { Set: KSPROPSETID_BtAudio, Id: what.0 as u32, Flags: KSPROPERTY_TYPE_GET } } };
                    let mut got = 0;
                    driver.KsProperty(&what, size_of::<KSIDENTIFIER>() as u32, std::ptr::null_mut(), 0, &mut got)
                };
                any |= one().is_ok();
            }
        }
        Ok(any)
    };
    ask().unwrap_or(false)
}

fn connect(address: &str, ids: &[DeviceInformation]) -> std::result::Result<(), &'static str> {
    if connected(address) {
        return Ok(());
    }
    if !sound(ids, true) && let Some(n) = number(address) {
        // asking what it can do makes Windows call it
        _ = BluetoothDevice::FromBluetoothAddressAsync(n).and_then(|d| d.join()).and_then(|d| d.GetRfcommServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)).and_then(|s| s.join());
        _ = BluetoothLEDevice::FromBluetoothAddressAsync(n).and_then(|d| d.join()).and_then(|d| d.GetGattServicesWithCacheModeAsync(BluetoothCacheMode::Uncached)).and_then(|s| s.join());
    }
    wait(address, true, 12).then_some(()).ok_or("Not found. Is it on and close by?")
}

fn disconnect(address: &str, ids: &[DeviceInformation]) {
    sound(ids, false);
    if wait(address, false, 2) {
        return;
    }
    const IOCTL_BTH_DISCONNECT_DEVICE: u32 = 0x41000C;
    let Some(n) = number(address) else { return };
    unsafe {
        let mut radio = HANDLE::default();
        let p = BLUETOOTH_FIND_RADIO_PARAMS { dwSize: size_of::<BLUETOOTH_FIND_RADIO_PARAMS>() as u32 };
        if let Ok(find) = BluetoothFindFirstRadio(&p, &mut radio) {
            let mut got = 0;
            _ = DeviceIoControl(radio, IOCTL_BTH_DISCONNECT_DEVICE, Some(&n as *const _ as _), 8, None, 0, Some(&mut got), None);
            _ = CloseHandle(radio);
            _ = BluetoothFindRadioClose(find);
        }
    }
}

fn pair(address: &str, ids: &[DeviceInformation]) -> std::result::Result<(), &'static str> {
    let mut why = "Couldn\u{2019}t pair. Is it still in pairing mode?";
    // the older kind first: that is the one with sound
    let mut ids: Vec<&DeviceInformation> = ids.iter().filter(|d| d.Pairing().and_then(|p| p.CanPair()).unwrap_or(false)).collect();
    ids.sort_by_key(|d| d.Id().map(|i| i.to_string_lossy().starts_with("BluetoothLE")).unwrap_or(true));
    for d in ids {
        let to = address.to_string();
        let one = || -> Result<DevicePairingResultStatus> {
            let custom = d.Pairing()?.Custom()?;
            custom.PairingRequested(&TypedEventHandler::<DeviceInformationCustomPairing, DevicePairingRequestedEventArgs>::new(move |_, a| {
                let Some(a) = a.as_ref() else { return Ok(()) };
                let wait = a.GetDeferral()?;
                let pin = a.Pin().unwrap_or_default().to_string_lossy();
                // runs on a thread of its own, so it can wait for the user
                let question = |doing: Doing| {
                    let (send, answer) = channel();
                    with(|s| s.answer = Some(send));
                    set(&to, Some(doing));
                    let got = answer.recv_timeout(Duration::from_secs(40)).ok().flatten();
                    set(&to, Some(Doing::Pairing));
                    got
                };
                match a.PairingKind()? {
                    DevicePairingKinds::ConfirmOnly => a.Accept()?,
                    DevicePairingKinds::DisplayPin => {
                        set(&to, Some(Doing::Type(pin)));
                        a.Accept()?;
                    }
                    DevicePairingKinds::ConfirmPinMatch => if question(Doing::Compare(pin)).is_some() { a.Accept()? },
                    DevicePairingKinds::ProvidePin => if let Some(pin) = question(Doing::WantsPin) { a.AcceptWithPin(&HSTRING::from(pin))? },
                    _ => {}
                }
                wait.Complete()
            }))?;
            let kinds = DevicePairingKinds::ConfirmOnly | DevicePairingKinds::DisplayPin | DevicePairingKinds::ProvidePin | DevicePairingKinds::ConfirmPinMatch;
            custom.PairAsync(kinds)?.join()?.Status()
        };
        match one() {
            Ok(DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired) => return Ok(()),
            Ok(DevicePairingResultStatus::AuthenticationFailure | DevicePairingResultStatus::InvalidCeremonyData) => why = "That PIN was not right",
            Ok(DevicePairingResultStatus::RejectedByHandler | DevicePairingResultStatus::PairingCanceled) => why = "Cancelled",
            _ => {}
        }
    }
    Err(why)
}

#[cfg(test)]
pub fn pretend(list: Vec<Device>, doing: Option<(String, Doing)>) {
    with(|s| (s.list, s.doing) = (tidy(list), doing));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_for_each_device() {
        let d = |address: &str, name: &str, paired, connected| Device { address: address.into(), name: name.into(), glyph: '\u{E702}', paired, connected, battery: None };
        let v = tidy(vec![d("1", "Zed", false, false), d("2", "", false, false), d("3", "Buds", true, false), d("3", "Buds", true, true),
            d("4", "Amp", true, false), d("5", "Zed", false, false), d("6", "Amp", true, false)]);
        let got: Vec<_> = v.iter().map(|d| (d.address.as_str(), d.connected)).collect();
        assert_eq!(got, [("3", true), ("4", false), ("6", false), ("1", false)]); // two of your own may share a name
        assert_eq!((glyph("Audio.Headphone"), glyph("Input.Gaming.Pad"), glyph("")), ('\u{E7F6}', '\u{E7FC}', '\u{E702}'));
    }

    /// Only looks. Run by hand: cargo test bluetooth -- --ignored --nocapture
    #[test]
    #[ignore]
    fn what_is_here() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        watch(true);
        for _ in 0..4 {
            std::thread::sleep(Duration::from_secs(2));
            println!("{} devices, still looking: {}", list().len(), looking());
        }
        let ends = || -> Result<Vec<GUID>> {
            unsafe {
                let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let e = all.EnumAudioEndpoints(eAll, DEVICE_STATE(DEVICE_STATEMASK_ALL))?;
                Ok((0..e.GetCount()?).filter_map(|i| PropVariantToGUID(&e.Item(i).ok()?.OpenPropertyStore(STGM_READ).ok()?.GetValue(&PKEY_Device_ContainerId).ok()?).ok()).collect())
            }
        };
        let ends = ends().unwrap();
        for d in list() {
            let own: Vec<GUID> = with(|s| s.found.values().filter(|i| address(i) == d.address).filter_map(container).collect());
            println!("{} {} paired {} connected {} ({}) battery {:?} sound entries {}", d.name, d.glyph.escape_unicode(), d.paired, d.connected, connected(&d.address), d.battery,
                ends.iter().filter(|e| own.contains(e)).count());
        }
        watch(false);
    }
}
