//! Where sound comes out, how loud each app is, and the sounds of our own.
use crate::win;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, SystemTime};
use windows::Media::{MediaProperties::{AudioEncodingQuality, MediaEncodingProfile}, Transcoding::MediaTranscoder};
use windows::Storage::Streams::{IRandomAccessStream, InMemoryRandomAccessStream};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{StructuredStorage::PropVariantToStringAlloc, *};
use windows::Win32::System::WinRT::{CreateRandomAccessStreamOnFile, CreateStreamOverRandomAccessStream};
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, Interface, PCWSTR, PSTR, Result};

pub struct Output {
    pub id: String,
    pub name: String,
    pub current: bool,
}

/// One app that has sound open. It can have several streams.
pub struct Voice {
    pub exe: String,
    pub name: String,
    pub level: f32,
    streams: Vec<ISimpleAudioVolume>,
}

fn devices() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

pub fn outputs() -> Vec<Output> {
    let read = || -> Result<Vec<Output>> {
        unsafe {
            let all = devices()?;
            let current = win::take(all.GetDefaultAudioEndpoint(eRender, eMultimedia)?.GetId()?);
            let list = all.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
            let mut v = vec![];
            for i in 0..list.GetCount()? {
                let d = list.Item(i)?;
                let id = win::take(d.GetId()?);
                let name = win::take(PropVariantToStringAlloc(&d.OpenPropertyStore(STGM_READ)?.GetValue(&PKEY_Device_FriendlyName)?)?);
                v.push(Output { current: id == current, id, name });
            }
            Ok(v)
        }
    };
    read().unwrap_or_default()
}

/// Makes a device the default for everything.
/// Windows has no public call for this. This is the one its own sound settings and every audio switcher use.
pub fn use_output(id: &str) {
    const POLICY: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IPOLICY: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
    const SET_DEFAULT: usize = 13; // place in the interface's table
    type SetDefault = unsafe extern "system" fn(*mut core::ffi::c_void, PCWSTR, i32) -> HRESULT;
    unsafe {
        let Ok(any) = CoCreateInstance::<_, IUnknown>(&POLICY, None, CLSCTX_ALL) else { return };
        let mut p = std::ptr::null_mut();
        if any.query(&IPOLICY, &mut p).is_err() || p.is_null() {
            return;
        }
        let policy = IUnknown::from_raw(p); // releases it at the end
        let set: SetDefault = std::mem::transmute(*(*(p as *const *const usize)).add(SET_DEFAULT));
        let id = HSTRING::from(id);
        for role in 0..3 {
            _ = set(p, PCWSTR(id.as_ptr()), role);
        }
        drop(policy);
    }
    win::forget_speakers();
}

pub fn voices() -> Vec<Voice> {
    thread_local!(static NAMES: RefCell<HashMap<String, String>> = RefCell::default());
    let read = || -> Result<Vec<Voice>> {
        unsafe {
            let device = devices()?.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
            let all = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None)?.GetSessionEnumerator()?;
            let mut v: Vec<Voice> = vec![];
            for i in 0..all.GetCount()? {
                let s: IAudioSessionControl2 = all.GetSession(i)?.cast()?;
                if s.IsSystemSoundsSession() == S_OK || s.GetState()? == AudioSessionStateExpired {
                    continue;
                }
                let pid = s.GetProcessId().unwrap_or(0);
                let exe = win::exe_of(pid);
                if exe.is_empty() || std::env::current_exe().is_ok_and(|me| me.as_os_str().eq_ignore_ascii_case(&exe)) {
                    continue;
                }
                let volume: ISimpleAudioVolume = s.cast()?;
                if let Some(old) = v.iter_mut().find(|o| o.exe == exe) {
                    old.streams.push(volume);
                    continue;
                }
                let name = NAMES.with_borrow_mut(|n| n.entry(exe.clone()).or_insert_with(|| win::AppId { id: String::new(), exe: exe.clone() }.name()).clone());
                let level = if volume.GetMute()?.as_bool() { 0.0 } else { volume.GetMasterVolume()? };
                v.push(Voice { exe, name, level, streams: vec![volume] });
            }
            v.sort_by_cached_key(|v| v.name.to_lowercase());
            Ok(v)
        }
    };
    read().unwrap_or_default()
}

impl Voice {
    pub fn set(&mut self, level: f32) {
        self.level = level;
        for s in &self.streams {
            unsafe { _ = (s.SetMasterVolume(level, std::ptr::null()), s.SetMute(false, std::ptr::null())) };
        }
    }
}

/// When one of our sounds is heard.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum When { Hover, Popup }

impl When {
    /// Where somebody's own sound is, next to the exe.
    fn file(self) -> PathBuf {
        std::env::current_exe().unwrap_or_default().with_file_name(match self { When::Hover => "hover.wav", When::Popup => "popup.wav" })
    }

    pub fn own(self) -> bool {
        self.file().exists()
    }

    pub fn forget(self) {
        _ = std::fs::remove_file(self.file());
        TOLD.lock().unwrap()[self as usize] = "";
    }

    /// What there is to say about the file that was chosen last.
    pub fn told(self) -> &'static str {
        TOLD.lock().unwrap()[self as usize]
    }

    /// Takes a file somebody has chosen as the sound, on a thread of its own, and lets it be heard.
    pub fn choose(self, path: String, volume: i32) {
        TOLD.lock().unwrap()[self as usize] = "One moment";
        std::thread::spawn(move || {
            unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
            // written beside it first, so the bar never reads half a sound
            let new = self.file().with_extension("new");
            let told = match shorten(&path) {
                None => "Windows cannot read a sound in that file.",
                Some(b) if std::fs::write(&new, &b).and_then(|_| std::fs::rename(&new, self.file())).is_err() => "That sound could not be saved.",
                _ => { play(self, volume); "" }
            };
            TOLD.lock().unwrap()[self as usize] = told;
            crate::panel::poke();
        });
    }
}

static TOLD: Mutex<[&str; 2]> = Mutex::new([""; 2]);
const LONGEST: u32 = 10; // seconds

/// The beginning of a sound file of any kind as a 16-bit WAV.
fn shorten(path: &str) -> Option<Vec<u8>> {
    let fits = |b: &[u8], most: u32| read_wav(b, 1.0).is_some_and(|(f, d)| f[..2] == [1, 0] && f[14..16] == [16, 0] && !d.is_empty()
        && d.len() as u64 <= most as u64 * u32::from_le_bytes([f[8], f[9], f[10], f[11]]) as u64);
    if std::fs::metadata(path).ok()?.len() < 4 << 20 && let Ok(b) = std::fs::read(path) && fits(&b, LONGEST) {
        return Some(b);
    }
    // an end behind the end of the sound may be refused
    [true, false].into_iter().find_map(|cut| convert(path, cut).ok()).filter(|b| fits(b, LONGEST + 1))
}

/// Windows turns whatever it can play into a WAV. Nothing of it is loaded unless this is called.
fn convert(path: &str, cut: bool) -> Result<Vec<u8>> {
    unsafe {
        let from: IRandomAccessStream = CreateRandomAccessStreamOnFile(&HSTRING::from(path), 0)?;
        let to = InMemoryRandomAccessStream::new()?;
        let t = MediaTranscoder::new()?;
        if cut { t.SetTrimStopTime(Duration::from_secs(LONGEST as u64).try_into().unwrap_or_default())? }
        let ready = t.PrepareStreamTranscodeAsync(&from, &to, &MediaEncodingProfile::CreateWav(AudioEncodingQuality::High)?)?.join()?;
        if !ready.CanTranscode()? { return Err(windows::Win32::Foundation::E_FAIL.into()) }
        ready.TranscodeAsync()?.join()?;
        let s: IStream = CreateStreamOverRandomAccessStream(&to)?;
        s.Seek(0, STREAM_SEEK_SET, None)?;
        let mut b = vec![0u8; to.Size()? as usize];
        let mut got = 0;
        s.Read(b.as_mut_ptr() as _, b.len() as u32, Some(&mut got)).ok()?;
        b.truncate(got as usize);
        Ok(b)
    }
}

/// Plays somebody's own sound, or else the one we bring, without waiting for it. Every sound plays to its end, also when the pointer
/// has left or the next one has started.
pub fn play(when: When, volume: i32) {
    static JOBS: OnceLock<Sender<(When, i32)>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || player(rx));
        tx
    });
    _ = jobs.send((when, volume));
}

fn player(jobs: Receiver<(When, i32)>) {
    let mut all: [Option<((i32, Option<SystemTime>), Player)>; 2] = [None, None]; // by `When`, with the volume and the age of the file
    loop {
        // An open stream keeps a laptop awake, so it goes away a while after the last sound.
        let job = if all.iter().any(|n| n.is_some()) { jobs.recv_timeout(Duration::from_secs(5)) } else { jobs.recv().map_err(|_| RecvTimeoutError::Disconnected) };
        match job {
            Ok((when, volume)) => {
                let (now, file) = (&mut all[when as usize], when.file());
                let key = (volume, std::fs::metadata(&file).and_then(|m| m.modified()).ok());
                if now.as_ref().is_none_or(|n| n.0 != key) {
                    drop(now.take()); // closes the old one first
                    let k = (volume as f32 / 100.0).powi(2); // ears hear loudness this way
                    *now = Player::new(&std::fs::read(file).unwrap_or(include_bytes!("../app/hover.wav").into()), k).map(|p| (key, p));
                }
                if let Some((_, p)) = now {
                    p.play();
                }
            }
            Err(RecvTimeoutError::Timeout) => all.iter_mut().for_each(|n| if n.as_ref().is_some_and(|n| n.1.busy() == 0) { *n = None }), // a long one may still be playing
            Err(_) => return,
        }
    }
}

/// One sound that can play several times at once. Windows mixes the streams.
struct Player {
    format: Vec<u8>, // a WAVEFORMATEX
    data: Vec<u8>,
    voices: Vec<(HWAVEOUT, Box<WAVEHDR>)>, // boxed, because Windows keeps the address
}

impl Player {
    const MOST: usize = 8;

    fn new(wav: &[u8], k: f32) -> Option<Player> {
        let (format, data) = read_wav(wav, k)?;
        Some(Player { format, data, voices: vec![] })
    }

    /// How many are being heard.
    fn busy(&self) -> usize {
        self.voices.iter().filter(|v| unsafe { std::ptr::read_volatile(&raw const v.1.dwFlags) } & WHDR_DONE == 0).count()
    }

    fn play(&mut self) {
        const SIZE: u32 = size_of::<WAVEHDR>() as u32;
        unsafe {
            // Windows sets the flag from another thread
            let free = self.voices.iter().position(|v| std::ptr::read_volatile(&raw const v.1.dwFlags) & WHDR_DONE != 0);
            let i = match free {
                Some(i) => i,
                None if self.voices.len() < Self::MOST => {
                    let mut out = HWAVEOUT::default();
                    if waveOutOpen(Some(&mut out), WAVE_MAPPER, self.format.as_ptr() as _, None, None, CALLBACK_NULL) != 0 {
                        return;
                    }
                    let mut head = Box::new(WAVEHDR { lpData: PSTR(self.data.as_mut_ptr()), dwBufferLength: self.data.len() as u32, ..Default::default() });
                    waveOutPrepareHeader(out, &mut *head, SIZE);
                    self.voices.push((out, head));
                    self.voices.len() - 1
                }
                None => return,
            };
            let (out, head) = &mut self.voices[i];
            waveOutWrite(*out, &mut **head, SIZE);
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        for (out, head) in &mut self.voices {
            unsafe {
                waveOutReset(*out);
                waveOutUnprepareHeader(*out, &mut **head, size_of::<WAVEHDR>() as u32);
                waveOutClose(*out);
            }
        }
    }
}

/// Format and samples of a WAV file, `k` times as loud. None if it is broken.
/// ponytail: only 16-bit files get quieter, others play as they are. Add formats if one is ever used.
fn read_wav(b: &[u8], k: f32) -> Option<(Vec<u8>, Vec<u8>)> {
    if b.get(..4)? != b"RIFF" || b.get(8..12)? != b"WAVE" {
        return None;
    }
    let (mut i, mut format) = (12, None::<Vec<u8>>);
    loop {
        let n = u32::from_le_bytes(b.get(i + 4..i + 8)?.try_into().ok()?) as usize;
        let body = b.get(i + 8..(i + 8).checked_add(n)?)?;
        match &b[i..i + 4] {
            b"fmt " if n >= 16 => {
                let mut f = body.to_vec();
                f.resize(n.max(18), 0); // the short form leaves out the size of what follows
                if 18 + u16::from_le_bytes([f[16], f[17]]) as usize > f.len() {
                    return None;
                }
                format = Some(f);
            }
            b"data" => {
                let (f, mut d) = (format?, body.to_vec());
                if f[..2] == [1, 0] && f[14..16] == [16, 0] {
                    for s in d.chunks_exact_mut(2) {
                        let v = i16::from_le_bytes([s[0], s[1]]) as f32 * k;
                        s.copy_from_slice(&(v as i16).to_le_bytes());
                    }
                }
                return Some((f, d));
            }
            _ => {}
        }
        i += 8 + n + (n & 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(samples: &[i16]) -> Vec<u8> {
        let mut b = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xAC\0\0\x88\x58\x01\0\x02\0\x10\0data".to_vec();
        b.extend((samples.len() as u32 * 2).to_le_bytes());
        b.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        b
    }

    #[test]
    fn sound_gets_quieter_and_broken_files_are_refused() {
        let b = wav(&[1000, -1000]);
        let (format, data) = read_wav(&b, 0.5).unwrap();
        assert_eq!(format.len(), 18);
        assert_eq!(data, [500i16, -500].iter().flat_map(|s| s.to_le_bytes()).collect::<Vec<_>>());
        assert!(read_wav(&b[..46], 0.5).is_none());
        assert!(read_wav(b"not a sound", 0.5).is_none());
    }

    /// Any kind of file becomes a short WAV. Needs what Windows plays media with, which some editions do not have.
    #[test]
    #[ignore]
    fn other_kinds_of_files_are_converted() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let at = |n: &str| std::env::temp_dir().join(format!("squeegee-sound-{}-{n}", std::process::id()));
        let long = |b: &[u8]| { let (f, d) = read_wav(b, 1.0).unwrap(); d.len() as f32 / u32::from_le_bytes([f[8], f[9], f[10], f[11]]) as f32 };
        let tone = |secs: usize| wav(&(0..44100 * secs).map(|i| ((i as f32 * 0.06).sin() * 9000.0) as i16).collect::<Vec<_>>());
        for (secs, want) in [(2, 2.0), (30, 10.0)] {
            std::fs::write(at("a.wav"), tone(secs)).unwrap();
            assert!((long(&shorten(at("a.wav").to_str().unwrap()).unwrap()) - want).abs() < 0.3);
            std::fs::write(at("b.mp3"), "").unwrap();
            unsafe { // an MP3 of it
                let from: IRandomAccessStream = CreateRandomAccessStreamOnFile(&HSTRING::from(at("a.wav").as_os_str()), 0).unwrap();
                let to: IRandomAccessStream = CreateRandomAccessStreamOnFile(&HSTRING::from(at("b.mp3").as_os_str()), 1).unwrap();
                MediaTranscoder::new().unwrap().PrepareStreamTranscodeAsync(&from, &to, &MediaEncodingProfile::CreateMp3(AudioEncodingQuality::Medium).unwrap()).unwrap().join().unwrap().TranscodeAsync().unwrap().join().unwrap();
            }
            let b = shorten(at("b.mp3").to_str().unwrap()).unwrap();
            println!("{secs} s of MP3 became {} s", long(&b));
            assert!((long(&b) - want).abs() < 0.3);
        }
        std::fs::write(at("a.wav"), "no sound at all").unwrap();
        assert!(shorten(at("a.wav").to_str().unwrap()).is_none() && shorten("Z:\\not there.mp3").is_none());
        _ = (std::fs::remove_file(at("a.wav")), std::fs::remove_file(at("b.mp3")));
    }

    /// Needs speakers, but is silent.
    #[test]
    #[ignore]
    fn sounds_overlap_and_streams_are_used_again() {
        let mut p = Player::new(&wav(&[0; 22050]), 1.0).unwrap(); // half a second
        for _ in 0..3 {
            p.play();
        }
        assert_eq!((p.voices.len(), p.busy()), (3, 3)); // none was cut off
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(p.busy(), 0); // all came to their end
        p.play();
        assert_eq!((p.voices.len(), p.busy()), (3, 1));
    }
}
