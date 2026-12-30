//! Where sound comes out, how loud each app is, and our own hover sound.
use crate::win;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::S_OK;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{StructuredStorage::PropVariantToStringAlloc, *};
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

/// Plays hover.wav from next to the exe, or else the sound we bring, without waiting for it. Every sound plays to its end, also when the pointer
/// has left or the next one has started.
pub fn hover(volume: i32) {
    static JOBS: OnceLock<Sender<i32>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (tx, rx) = channel();
        std::thread::spawn(move || player(rx));
        tx
    });
    _ = jobs.send(volume);
}

fn player(jobs: Receiver<i32>) {
    let mut now = None::<(i32, Player)>;
    loop {
        // An open stream keeps a laptop awake, so it goes away a while after the last sound.
        let job = if now.is_some() { jobs.recv_timeout(Duration::from_secs(5)) } else { jobs.recv().map_err(|_| RecvTimeoutError::Disconnected) };
        match job {
            Ok(volume) => {
                if now.as_ref().is_none_or(|n| n.0 != volume) {
                    drop(now.take()); // closes the old one first
                    let file = std::env::current_exe().unwrap_or_default().with_file_name("hover.wav");
                    let k = (volume as f32 / 100.0).powi(2); // ears hear loudness this way
                    now = Player::new(&std::fs::read(file).unwrap_or(include_bytes!("../app/hover.wav").into()), k).map(|p| (volume, p));
                }
                if let Some((_, p)) = &mut now {
                    p.play();
                }
            }
            Err(RecvTimeoutError::Timeout) => now = None,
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

    /// Needs speakers, but is silent.
    #[test]
    #[ignore]
    fn sounds_overlap_and_streams_are_used_again() {
        let busy = |p: &Player| p.voices.iter().filter(|v| unsafe { std::ptr::read_volatile(&raw const v.1.dwFlags) } & WHDR_DONE == 0).count();
        let mut p = Player::new(&wav(&[0; 22050]), 1.0).unwrap(); // half a second
        for _ in 0..3 {
            p.play();
        }
        assert_eq!((p.voices.len(), busy(&p)), (3, 3)); // none was cut off
        std::thread::sleep(Duration::from_millis(1200));
        assert_eq!(busy(&p), 0); // all came to their end
        p.play();
        assert_eq!((p.voices.len(), busy(&p)), (3, 1));
    }
}
