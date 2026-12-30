//! Work on files that can be taken back. The shell does it, on a thread of its own; what it did is written down in a
//! file beside the program, so that every window of the browser, also a later one, can turn it back and do it again.
use crate::{files, win};
use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::UI::Shell::*;
use windows::core::{HRESULT, HSTRING, PCWSTR, Ref, Result, implement};

pub enum Job { Delete(Vec<String>), Copy(Vec<String>, String), Move(Vec<String>, String, u32), Rename(String, String), Folder(String, String), Undo, Redo }

/// One thing that happened: 'M'oved (also renamed), put in the 'B'in (`to` is where it lies there), or 'N'ew at `to`.
#[derive(Clone, PartialEq, Debug)]
pub struct Act { pub kind: char, pub from: String, pub to: String }

const MOST: usize = 60;
static BUSY: AtomicU32 = AtomicU32::new(0);
thread_local!(static SEEN: RefCell<(Vec<Act>, HashSet<String>)> = RefCell::default()); // what was done, and what was there before at places something came to

pub fn busy() -> bool {
    BUSY.load(SeqCst) > 0
}

pub fn start(job: Job) {
    BUSY.fetch_add(1, SeqCst);
    std::thread::spawn(move || {
        unsafe { _ = OleInitialize(None) };
        if let Err(e) = perform(job) && ![0x80270000, 0x800704C7].contains(&(e.code().0 as u32)) { // the user said no
            files::told(e.message());
            win::note(&format!("files: {e}"));
        }
        BUSY.fetch_sub(1, SeqCst);
    });
}

fn perform(job: Job) -> Result<()> {
    let back = matches!(job, Job::Undo);
    let usual = FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR;
    let (acts, end) = match job {
        Job::Undo | Job::Redo => {
            let (mut undo, mut redo) = load();
            let Some(last) = (if back { &mut undo } else { &mut redo }).pop() else {
                files::told(if back { "Nothing to undo" } else { "Nothing to redo" }.into());
                return Ok(());
            };
            save(&undo, &redo);
            let (acts, end) = turn_back(&last);
            let n = acts.len();
            if n == 0 && end.is_ok() {
                files::told("That can no longer be undone, the files are not there any more".into());
            }
            if n > 0 {
                let (mut undo, mut redo) = load();
                (if back { &mut redo } else { &mut undo }).push(acts);
                save(&undo, &redo);
                files::told(format!("{}: {n} item{}", if back { "Undone" } else { "Done again" }, if n == 1 { "" } else { "s" }));
            }
            return end;
        }
        Job::Delete(all) => {
            let mut state = SHELLSTATEA::default();
            unsafe { SHGetSetSettings(Some(&mut state), SSF_NOCONFIRMRECYCLE, false) };
            let ask = state._bitfield1 & 4 == 0; // "Display delete confirmation dialog" of the Recycle Bin
            operate(FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING | if ask { FILEOPERATION_FLAGS(0) } else { FOF_NOCONFIRMATION }, |op| each(&all, |i| unsafe { op.DeleteItem(i, None) }))
        }
        Job::Copy(all, to) => {
            let here = all.iter().all(|p| Path::new(p).parent() == Some(Path::new(&to))); // a copy beside itself gets another name
            operate(if here { usual | FOF_RENAMEONCOLLISION } else { usual }, |op| { let to = item(&to)?; each(&all, |i| unsafe { op.CopyItem(i, &to, None, None) }) })
        }
        Job::Move(all, to, clipboard) => {
            let all: Vec<String> = all.into_iter().filter(|p| Path::new(p).parent() != Some(Path::new(&to))).collect();
            let done = operate(usual, |op| { let to = item(&to)?; each(&all, |i| unsafe { op.MoveItem(i, &to, None, None) }) });
            unsafe {
                // what was cut can be put down only once
                if !done.0.is_empty() && clipboard != 0 && clipboard == GetClipboardSequenceNumber() && OpenClipboard(None).is_ok() { _ = (EmptyClipboard(), CloseClipboard()) }
            }
            done
        }
        Job::Rename(path, name) => operate(usual, |op| unsafe { op.RenameItem(&item(&path)?, &HSTRING::from(name), None).map(|_| 1) }),
        Job::Folder(dir, name) => operate(usual, |op| unsafe { op.NewItem(&item(&dir)?, FILE_ATTRIBUTE_DIRECTORY.0, &HSTRING::from(name), None, None).map(|_| 1) }),
    };
    record(acts);
    end
}

/// Something new was done. What was undone before cannot be done again after that.
pub fn record(acts: Vec<Act>) {
    if !acts.is_empty() {
        let (mut undo, _) = load();
        undo.push(acts);
        save(&undo, &[]);
    }
}

fn item(path: &str) -> Result<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }
}

/// Those that are there. Gives how many.
fn each(all: &[String], f: impl Fn(&IShellItem) -> Result<()>) -> Result<usize> {
    let mut n = 0;
    for p in all {
        if let Ok(i) = item(p) { f(&i)?; n += 1 }
    }
    Ok(n)
}

fn operate(flags: FILEOPERATION_FLAGS, f: impl FnOnce(&IFileOperation) -> Result<usize>) -> (Vec<Act>, Result<()>) {
    SEEN.take();
    let end = (|| unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(flags)?;
        let sink: IFileOperationProgressSink = Scribe.into();
        let id = op.Advise(&sink)?;
        if f(&op)? > 0 {
            op.PerformOperations()?; // asks by itself where that is needed
        }
        op.Unadvise(id)
    })();
    (whole(SEEN.take().0), end) // also when it was stopped halfway
}

/// A folder stands for everything that came along inside it.
fn whole(acts: Vec<Act>) -> Vec<Act> {
    let tops: HashSet<(char, String)> = acts.iter().map(|a| (a.kind, a.to.to_lowercase())).collect();
    acts.into_iter().filter(|a| !Path::new(&a.to.to_lowercase()).ancestors().skip(1).any(|p| tops.contains(&(a.kind, p.to_string_lossy().into_owned())))).collect()
}

fn turn_back(acts: &[Act]) -> (Vec<Act>, Result<()>) {
    // new things go to the bin, never away for good without asking
    let done = operate(FOF_ALLOWUNDO | FOF_NOCONFIRMMKDIR | FOFX_RECYCLEONDELETE | FOF_WANTNUKEWARNING | if acts.iter().all(|a| a.kind == 'N') { FOF_NOCONFIRMATION } else { FILEOPERATION_FLAGS(0) }, |op| {
        let mut n = 0;
        for a in acts.iter().rev() {
            let Ok(i) = item(&a.to) else { continue };
            unsafe {
                if a.kind == 'N' {
                    op.DeleteItem(&i, None)?;
                } else {
                    let (Some(dir), Some(name)) = (Path::new(&a.from).parent(), Path::new(&a.from).file_name()) else { continue };
                    let Ok(dir) = item(&dir.to_string_lossy()) else { continue };
                    if Path::new(&a.to).parent() == Path::new(&a.from).parent() { op.RenameItem(&i, &HSTRING::from(name), None)? } else { op.MoveItem(&i, &dir, &HSTRING::from(name), None)? }
                }
            }
            n += 1;
        }
        Ok(n)
    });
    // the bin keeps a small file with the old name beside everything in it
    for a in acts.iter().filter(|a| a.kind == 'B' && !Path::new(&a.to).exists()) {
        let p = Path::new(&a.to);
        if let Some(rest) = p.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix("$R")) {
            _ = std::fs::remove_file(p.with_file_name(format!("$I{rest}")));
        }
    }
    done
}

// ---- the list

fn file() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("squeegee-undo.txt")
}

fn parse(text: &str) -> (Vec<Vec<Act>>, Vec<Vec<Act>>) {
    let (mut undo, mut redo) = (vec![], vec![]);
    for l in text.lines() {
        let mut parts = l.split('\t');
        let to = if parts.next() == Some("undo") { &mut undo } else { &mut redo };
        let acts: Vec<Act> = parts.filter_map(|p| { let mut p = p.split('|'); Some(Act { kind: p.next()?.chars().next()?, from: p.next()?.into(), to: p.next()?.into() }) }).collect();
        if !acts.is_empty() { to.push(acts) }
    }
    (undo, redo)
}

fn text(undo: &[Vec<Act>], redo: &[Vec<Act>]) -> String {
    let line = |word: &str, acts: &Vec<Act>| acts.iter().fold(word.to_string(), |l, a| l + &format!("\t{}|{}|{}", a.kind, a.from, a.to)) + "\n"; // no name can have those signs
    undo[undo.len().saturating_sub(MOST)..].iter().map(|a| line("undo", a)).chain(redo.iter().map(|a| line("redo", a))).collect()
}

fn load() -> (Vec<Vec<Act>>, Vec<Vec<Act>>) {
    parse(&std::fs::read_to_string(file()).unwrap_or_default())
}

/// ponytail: two windows that finish something in the same millisecond can lose one entry. A named mutex would end that.
fn save(undo: &[Vec<Act>], redo: &[Vec<Act>]) {
    if let Err(e) = std::fs::write(file(), text(undo, redo)) {
        win::note(&format!("could not save what can be undone: {e}"));
    }
}

// ---- the shell tells what it does

fn path_of(i: Ref<IShellItem>) -> Option<String> {
    unsafe {
        let p = i.as_ref()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let t = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        t
    }
}

/// Remembers whether something is at the place already: then this puts folders together or replaces a file.
fn before(i: Ref<IShellItem>, to: Ref<IShellItem>, name: &PCWSTR) {
    let name = unsafe { if name.is_null() { None } else { name.to_string().ok() } }.filter(|n| !n.is_empty()).or_else(|| Path::new(&path_of(i)?).file_name().map(|n| n.to_string_lossy().into_owned()));
    if let (Some(to), Some(name)) = (path_of(to), name) {
        let p = Path::new(&to).join(name);
        if p.exists() { SEEN.with_borrow_mut(|s| s.1.insert(p.to_string_lossy().to_lowercase())); }
    }
}

fn done(kind: char, ok: HRESULT, from: Option<String>, to: Option<String>) {
    let Some(to) = to.filter(|_| ok.is_ok()) else { return };
    let from = from.unwrap_or_default();
    SEEN.with_borrow_mut(|(acts, there)| {
        let old = there.contains(&to.to_lowercase());
        // out of the bin: turned back, that is something new
        let kind = if kind == 'M' && from.to_lowercase().contains(r"\$recycle.bin\") { 'N' } else { kind };
        // put together with what was there: only the parts count. A copy over an old file cannot be turned back either.
        if old && (kind == 'N' || Path::new(&to).is_dir()) { return }
        acts.push(Act { kind, from: if kind == 'N' { String::new() } else { from }, to });
    });
}

#[implement(IFileOperationProgressSink)]
struct Scribe;

type Item<'a> = Ref<'a, IShellItem>;
impl IFileOperationProgressSink_Impl for Scribe_Impl {
    fn StartOperations(&self) -> Result<()> { Ok(()) }
    fn FinishOperations(&self, _: HRESULT) -> Result<()> { Ok(()) }
    fn PreRenameItem(&self, _: u32, _: Item, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostRenameItem(&self, _: u32, i: Item, name: &PCWSTR, ok: HRESULT, new: Item) -> Result<()> {
        let from = path_of(i);
        let to = path_of(new).or_else(|| Some(Path::new(from.as_ref()?).with_file_name(unsafe { name.to_string() }.ok()?).to_string_lossy().into_owned()));
        done('M', ok, from, to);
        Ok(())
    }
    fn PreMoveItem(&self, _: u32, i: Item, to: Item, name: &PCWSTR) -> Result<()> { before(i, to, name); Ok(()) }
    fn PostMoveItem(&self, _: u32, i: Item, _: Item, _: &PCWSTR, ok: HRESULT, new: Item) -> Result<()> { done('M', ok, path_of(i), path_of(new)); Ok(()) }
    fn PreCopyItem(&self, _: u32, i: Item, to: Item, name: &PCWSTR) -> Result<()> { before(i, to, name); Ok(()) }
    fn PostCopyItem(&self, _: u32, _: Item, _: Item, _: &PCWSTR, ok: HRESULT, new: Item) -> Result<()> { done('N', ok, None, path_of(new)); Ok(()) }
    fn PreDeleteItem(&self, _: u32, _: Item) -> Result<()> { Ok(()) }
    fn PostDeleteItem(&self, _: u32, i: Item, ok: HRESULT, bin: Item) -> Result<()> { done('B', ok, path_of(i), path_of(bin)); Ok(()) }
    fn PreNewItem(&self, _: u32, _: Item, _: &PCWSTR) -> Result<()> { Ok(()) }
    fn PostNewItem(&self, _: u32, _: Item, _: &PCWSTR, _: &PCWSTR, _: u32, ok: HRESULT, new: Item) -> Result<()> { done('N', ok, None, path_of(new)); Ok(()) }
    fn UpdateProgress(&self, _: u32, _: u32) -> Result<()> { Ok(()) }
    fn ResetTimer(&self) -> Result<()> { Ok(()) }
    fn PauseTimer(&self) -> Result<()> { Ok(()) }
    fn ResumeTimer(&self) -> Result<()> { Ok(()) }
}

#[cfg(test)]
pub static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(()); // tests that write the same list take turns

#[cfg(test)]
pub fn wait() {
    while busy() { std::thread::sleep(std::time::Duration::from_millis(10)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything there and back again, in a folder of our own, through the real Recycle Bin.
    #[test]
    fn undo_and_redo() {
        let _one = ONE.lock().unwrap();
        let d = std::env::temp_dir().join(format!("squeegee-undo-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&d); // of an earlier run of this test
        std::fs::create_dir_all(d.join("a").join("in")).unwrap();
        std::fs::create_dir_all(d.join("b").join("both")).unwrap();
        std::fs::create_dir_all(d.join("both")).unwrap();
        for (f, t) in [("one.txt", "1"), (r"a\in\deep.txt", "2"), (r"both\new.txt", "3"), (r"b\both\old.txt", "4")] { std::fs::write(d.join(f), t).unwrap() }
        let p = |n: &str| d.join(n).to_string_lossy().into_owned();
        let all = || { let mut v = vec![]; let mut todo = vec![d.clone()]; while let Some(x) = todo.pop() { for f in std::fs::read_dir(x).unwrap().flatten() { if f.path().is_dir() { todo.push(f.path()) } v.push(f.path().strip_prefix(&d).unwrap().to_string_lossy().into_owned()) } } v.sort(); v };
        let go = |j| { start(j); wait() };
        let begin = all();
        let jobs: Vec<Box<dyn Fn() -> Job>> = vec![
            Box::new(|| Job::Delete(vec![p("one.txt"), p("a")])), Box::new(|| Job::Move(vec![p("one.txt"), p("a")], p("b"), 0)), Box::new(|| Job::Copy(vec![p("a"), p("one.txt")], p("b"))),
            Box::new(|| Job::Copy(vec![p("one.txt")], p(""). trim_end_matches('\\').into())), Box::new(|| Job::Rename(p("a"), "z".into())), Box::new(|| Job::Folder(p("a"), "fresh".into())),
            Box::new(|| Job::Copy(vec![p("both")], p("b"))), // into a folder that is there: only what is new in it may go again
        ];
        for (i, j) in jobs.iter().enumerate() {
            go(j());
            let after = all();
            assert_ne!(after, begin, "{i} did nothing");
            for _ in 0..2 {
                go(Job::Undo);
                assert_eq!(all(), begin, "undo of {i}");
                go(Job::Redo);
                assert_eq!(all(), after, "redo of {i}");
            }
            go(Job::Undo);
            assert_eq!(all(), begin, "undo of {i}");
        }
        assert_eq!(std::fs::read_to_string(d.join(r"a\in\deep.txt")).unwrap(), "2");
        let a = |k, f: &str, t: &str| Act { kind: k, from: f.into(), to: t.into() };
        let both = (vec![vec![a('M', r"C:\a b", r"C:\c")], vec![a('N', "", r"C:\d"), a('B', r"C:\e", r"C:\$Recycle.Bin\$R1")]], vec![vec![a('N', "", "x")]]);
        assert_eq!(parse(&text(&both.0, &both.1)), both);
        std::fs::remove_dir_all(&d).unwrap();
        _ = std::fs::remove_file(file());
    }
}
