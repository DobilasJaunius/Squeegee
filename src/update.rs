//! Newer versions from GitHub. Nobody is asked before Settings > Squeegee is opened, and nothing is replaced before the user says so.
use crate::{panel, setup, win};
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Data::Json::*;
use windows::Win32::Networking::WinInet::*;
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::Com::*;
use windows::core::{HSTRING, w};

/// A build for trying things out can say that it is an older one.
// Cargo knows only three numbers; a hotfix adds its fourth here, and the next version takes it away again
pub const VERSION: &str = match option_env!("SQUEEGEE_VERSION") { Some(v) => v, None => concat!(env!("CARGO_PKG_VERSION"), ".2") };
const LIST: &str = "https://api.github.com/repos/DobilasJaunius/Squeegee/releases?per_page=30";
const FILES: &str = "https://github.com/DobilasJaunius/Squeegee/releases/download/";
const FILE: &str = "squeegee.exe";
const MOST: usize = 64 << 20; // bytes, far more than the program has
const FRESH: Duration = Duration::from_secs(600); // GitHub answers 60 times an hour

#[derive(Clone, PartialEq, Debug)]
pub struct News {
    pub version: String,
    pub notes: Vec<String>, // of every version since this one
    url: String,
    size: usize,
    hash: String,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Found { Asking, Current, New(News), Failed }

#[derive(Clone, PartialEq, Debug)]
pub enum Step { Idle, Loading(u32), Placing, Failed(String), Done } // Loading in percent

static FOUND: Mutex<(Found, Option<Instant>)> = Mutex::new((Found::Asking, None));
static STEP: Mutex<(Step, u32)> = Mutex::new((Step::Idle, 0)); // and which try it is: one that was given up may still be reading

pub fn found() -> Found {
    FOUND.lock().unwrap().0.clone()
}

pub fn step() -> Step {
    STEP.lock().unwrap().0.clone()
}

/// The new version is in place and runs; this window is still the old one.
pub fn done() -> bool {
    step() == Step::Done
}

fn numbers(v: &str) -> Option<Vec<u32>> {
    v.trim_start_matches('v').split('.').map(|n| n.parse().ok()).collect()
}

/// Asks GitHub in the background, unless it has answered a moment ago. The window hears about it.
pub fn check(again: bool) {
    if cfg!(test) { return }
    {
        let mut f = FOUND.lock().unwrap();
        if !again && f.0 != Found::Failed && f.1.is_some_and(|t| t.elapsed() < FRESH) { return }
        *f = (Found::Asking, Some(Instant::now()));
    }
    std::thread::spawn(|| {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let new = fetch(LIST, MOST, |_| true).and_then(|b| read(&String::from_utf8_lossy(&b), VERSION));
        FOUND.lock().unwrap().0 = match new {
            Ok(Some(n)) => Found::New(n),
            Ok(None) => Found::Current,
            Err(e) => { win::note(&format!("no answer about new versions: {e}")); Found::Failed }
        };
        panel::poke();
    });
}

/// The newest version in GitHub's list if it is newer than `now`, with what has changed since.
fn read(list: &str, now: &str) -> Result<Option<News>, String> {
    let text = |o: &JsonObject, k: &str| o.GetNamedString(&HSTRING::from(k)).map(|t| t.to_string_lossy()).unwrap_or_default();
    let all = JsonArray::Parse(&HSTRING::from(list)).map_err(|e| e.message())?;
    let now = numbers(now).ok_or("a version without numbers")?;
    let mut new = vec![];
    for i in 0..all.Size().map_err(|e| e.message())? {
        let Ok(o) = all.GetObjectAt(i) else { continue };
        let hidden = |k| o.GetNamedBoolean(&HSTRING::from(k)).unwrap_or(true);
        if hidden("draft") || hidden("prerelease") { continue }
        if let Some(v) = numbers(&text(&o, "tag_name")).filter(|v| *v > now) { new.push((v, o)) }
    }
    new.sort_by(|a, b| b.0.cmp(&a.0));
    let Some((_, first)) = new.first() else { return Ok(None) };
    let files = first.GetNamedArray(&HSTRING::from("assets")).map_err(|e| e.message())?;
    let file = (0..files.Size().unwrap_or(0)).filter_map(|i| files.GetObjectAt(i).ok()).find(|f| text(f, "name") == FILE).ok_or("that version has no program")?;
    let name = |o: &JsonObject| text(o, "tag_name").trim_start_matches('v').to_string();
    let mut notes = vec![];
    for (_, o) in &new {
        if new.len() > 1 { notes.push(format!("Version {}", name(o))) }
        notes.extend(plain(&text(o, "body")));
        notes.push(String::new());
    }
    notes.truncate(300);
    while notes.last().is_some_and(|n| n.is_empty()) { notes.pop(); }
    let n = News { version: name(first), notes, url: text(&file, "browser_download_url"), size: file.GetNamedNumber(&HSTRING::from("size")).unwrap_or(0.0) as usize,
        hash: text(&file, "digest").strip_prefix("sha256:").unwrap_or_default().to_lowercase() };
    // only from our own page, and only what can be checked
    if n.url.starts_with(FILES) && n.hash.len() == 64 && (1..=MOST).contains(&n.size) { Ok(Some(n)) } else { Err("that version cannot be checked".into()) }
}

/// Markdown as lines to read.
fn plain(body: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for l in body.lines().map(str::trim) {
        let (dot, l) = match l.strip_prefix("- ").or(l.strip_prefix("* ")) { Some(l) => ("\u{2022} ", l), None => ("", l.trim_start_matches('#')) };
        let l: String = l.replace(['`', '*'], "").trim().chars().filter(|c| !c.is_control()).take(600).collect();
        if !l.is_empty() || out.last().is_some_and(|o| !o.is_empty()) { out.push(format!("{dot}{l}")) }
    }
    out
}

/// Reads an address. `go` hears how much there is and says whether to go on.
fn fetch(url: &str, most: usize, mut go: impl FnMut(usize) -> bool) -> Result<Vec<u8>, String> {
    struct Handle(*mut std::ffi::c_void);
    impl Drop for Handle {
        fn drop(&mut self) { unsafe { _ = InternetCloseHandle(self.0) } }
    }
    let open = |h: *mut std::ffi::c_void| if h.is_null() { Err(windows::core::Error::from_thread().message()) } else { Ok(Handle(h)) };
    unsafe {
        let net = open(InternetOpenW(w!("Squeegee"), INTERNET_OPEN_TYPE_PRECONFIG.0 as u32, None, None, 0))?;
        for o in [INTERNET_OPTION_CONNECT_TIMEOUT, INTERNET_OPTION_RECEIVE_TIMEOUT] {
            _ = InternetSetOptionW(Some(net.0), o, Some(&15000u32 as *const u32 as _), 4);
        }
        let flags = INTERNET_FLAG_SECURE | INTERNET_FLAG_RELOAD | INTERNET_FLAG_NO_CACHE_WRITE | INTERNET_FLAG_NO_COOKIES | INTERNET_FLAG_NO_AUTH | INTERNET_FLAG_NO_UI;
        let page = open(InternetOpenUrlW(net.0, &HSTRING::from(url), None, flags, None))?;
        let (mut code, mut len) = (0u32, 4u32);
        _ = HttpQueryInfoW(page.0, HTTP_QUERY_STATUS_CODE | HTTP_QUERY_FLAG_NUMBER, Some(&mut code as *mut u32 as _), &mut len, None);
        if code != 200 { return Err(format!("GitHub answered {code}")) }
        let (mut all, mut part) = (vec![], vec![0u8; 1 << 16]);
        loop {
            let mut n = 0;
            InternetReadFile(page.0, part.as_mut_ptr() as _, part.len() as u32, &mut n).map_err(|e| e.message())?;
            if n == 0 { return Ok(all) }
            all.extend_from_slice(&part[..n as usize]);
            if all.len() > most { return Err("the file is too large".into()) }
            if !go(all.len()) { return Err(STOPPED.into()) }
        }
    }
}

fn hash(data: &[u8]) -> String {
    let mut out = [0u8; 32];
    if unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }.is_err() { return String::new() }
    out.iter().map(|b| format!("{b:02x}")).collect()
}

fn load(n: &News, go: impl FnMut(usize) -> bool) -> Result<Vec<u8>, String> {
    let data = fetch(&n.url, n.size, go)?;
    if data.len() == n.size && hash(&data) == n.hash { Ok(data) } else { Err("the file did not arrive as it was published".into()) }
}

/// Puts the new program where `exe` is, which may be running: Windows lets it be renamed, but not written to.
fn place(exe: &Path, data: &[u8]) -> std::io::Result<()> {
    let (new, old) = (exe.with_file_name("squeegee-new.exe"), exe.with_file_name(OLD));
    std::fs::write(&new, data)?;
    std::fs::rename(exe, &old).inspect_err(|_| _ = std::fs::remove_file(&new))?;
    std::fs::rename(&new, exe).inspect_err(|_| _ = std::fs::rename(&old, exe))
}

const OLD: &str = "squeegee-old.exe";
const STOPPED: &str = "stopped";

/// The version before this one, once nothing of it runs any more.
pub fn sweep() {
    let old = setup::me().with_file_name(OLD);
    std::thread::spawn(move || for _ in 0..60 {
        // the window that has updated us is still closing
        if !old.exists() || std::fs::remove_file(&old).is_ok() { break }
        std::thread::sleep(Duration::from_millis(250));
    });
}

fn begin() -> Option<u32> {
    let mut s = STEP.lock().unwrap();
    if !matches!(s.0, Step::Idle | Step::Failed(_)) { return None }
    *s = (Step::Loading(0), s.1 + 1);
    Some(s.1)
}

/// The next step of a try. False if it was given up.
fn go_on(try_: u32, to: Step) -> bool {
    let mut s = STEP.lock().unwrap();
    if s.1 != try_ || !matches!(s.0, Step::Loading(_)) { return false }
    if s.0 != to { s.0 = to; panel::poke() }
    true
}

/// Loads the new version, puts it in place and starts it.
pub fn install(n: News) {
    let Some(try_) = begin() else { return };
    std::thread::spawn(move || {
        let on = |to| go_on(try_, to);
        let end = load(&n, |got| on(Step::Loading((got * 100 / n.size) as u32))).and_then(|data| {
            if !on(Step::Placing) { return Err(STOPPED.into()) }
            let exe = setup::me();
            place(&exe, &data).map_err(|e| format!("{e} Close other windows of Squeegee and try again."))?;
            setup::replaced(&exe, &n.version);
            setup::quit();
            Command::new(&exe).spawn().map(|_| ()).map_err(|e| e.to_string())
        });
        let mut s = STEP.lock().unwrap();
        if s.1 == try_ { s.0 = end.map_or_else(Step::Failed, |_| Step::Done) }
        drop(s);
        panel::poke();
    });
}

/// The window closes: loading ends, but a version that is being put in place still gets there, or there would be no dock.
pub fn finish() {
    if cancel() { return }
    for _ in 0..400 {
        if step() != Step::Placing { break }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Stops loading, or forgets what went wrong. Once the new version is being put in place it is too late: false.
pub fn cancel() -> bool {
    let mut s = STEP.lock().unwrap();
    if matches!(s.0, Step::Placing | Step::Done) { return false }
    *s = (Step::Idle, s.1 + 1);
    true
}

#[cfg(test)]
pub static ALONE: Mutex<()> = Mutex::new(()); // for the tests that set these

#[cfg(test)]
pub fn pretend(f: Found, s: Step) {
    FOUND.lock().unwrap().0 = f;
    STEP.lock().unwrap().0 = s;
}

#[cfg(test)]
pub fn example(lines: usize) -> News {
    News { version: "9.1.0".into(), notes: (0..lines).map(|i| format!("\u{2022} Change number {i}, told in a sentence that is long enough to need a second line in this window")).collect(), url: String::new(), size: 1, hash: String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, body: &str, more: &str, url: &str) -> String {
        let h = "AB".repeat(32);
        format!(r#"{{"tag_name":"{tag}","draft":false,"prerelease":false,"body":"{body}","assets":[{{"name":"Squeegee-Setup.exe"}},{{"name":"squeegee.exe","size":5,"digest":"sha256:{h}","browser_download_url":"{url}{tag}/squeegee.exe"}}]{more}}}"#)
    }

    #[test]
    fn finds_what_is_newer_and_tells_what_changed() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let (a, b, c) = (release("v0.9.2", r"## New\n\n- **One** `x`\n* Two", "", FILES), release("v0.10.0", "Ten", "", FILES), release("v0.9.0", "Old", "", FILES));
        let n = read(&format!("[{a},{b},{c}]"), "0.9.0").unwrap().unwrap();
        assert_eq!((n.version.as_str(), n.size, n.url.ends_with("v0.10.0/squeegee.exe"), n.hash == "ab".repeat(32)), ("0.10.0", 5, true, true)); // 10 is more than 9
        assert_eq!(n.notes, ["Version 0.10.0", "Ten", "", "Version 0.9.2", "New", "", "\u{2022} One x", "\u{2022} Two"]);
        assert_eq!(read(&format!("[{c}]"), "0.9.0"), Ok(None));
        let hotfix = format!("[{}]", release("v0.9.4.1", "Fix", "", FILES));
        assert!(read(&hotfix, "0.9.4").unwrap().is_some() && read(&hotfix, "0.9.4.1") == Ok(None) && read(&hotfix, "0.9.5") == Ok(None));
        assert_eq!(read(&format!("[{}]", release("v1.0.0", "", "", FILES).replace("\"draft\":false", "\"draft\":true")), "0.9.0"), Ok(None));
        assert!(read(&format!("[{}]", release("v1.0.0", "", "", "https://example.com/")), "0.9.0").is_err()); // from somewhere else
        assert!(read(&format!("[{}]", release("v1.0.0", "", "", FILES).replace("sha256:", "")), "0.9.0").is_err()); // cannot be checked
        assert!(read(r#"{"message":"API rate limit exceeded"}"#, "0.9.0").is_err());
    }

    #[test]
    fn takes_the_place_of_the_old_one() {
        assert_eq!(hash(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let dir = std::env::temp_dir().join(format!("squeegee-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("squeegee.exe");
        for v in ["one", "two", "three"] {
            if !exe.exists() { std::fs::write(&exe, "zero").unwrap() }
            place(&exe, v.as_bytes()).unwrap();
            assert_eq!(std::fs::read_to_string(&exe).unwrap(), v);
            assert!(!dir.join("squeegee-new.exe").exists());
        }
        assert_eq!(std::fs::read_to_string(dir.join(OLD)).unwrap(), "two");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_try_that_was_given_up_stays_so() {
        let _alone = ALONE.lock();
        let one = begin().unwrap();
        assert!(go_on(one, Step::Loading(5)) && begin().is_none());
        assert!(cancel() && !go_on(one, Step::Loading(6)));
        let two = begin().unwrap();
        assert!(!go_on(one, Step::Placing) && go_on(two, Step::Placing));
        assert!(!cancel()); // too late
        pretend(Found::Asking, Step::Idle);
    }

    /// Needs the network: asks GitHub as an older version would, loads the program and checks it.
    #[test]
    #[ignore]
    fn loads_the_newest_from_github() {
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let list = fetch(LIST, MOST, |_| true).unwrap();
        let n = read(&String::from_utf8_lossy(&list), "0.0.1").unwrap().unwrap();
        println!("{} {} {:#?}", n.version, n.url, n.notes);
        let data = load(&n, |_| true).unwrap();
        assert_eq!(&data[..2], b"MZ");
        assert_eq!(load(&n, |_| false), Err(STOPPED.into()));
        assert!(load(&News { hash: "0".repeat(64), ..n }, |_| true).is_err());
        assert!(fetch("https://github.com/DobilasJaunius/Squeegee/releases/download/none/none", MOST, |_| true).is_err());
    }
}
