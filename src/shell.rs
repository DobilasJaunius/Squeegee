//! What the file browser leaves to the shell of Windows: menus, copying, the Recycle Bin, dragging, and hearing of changes.
use crate::files::{self, CHANGED, Entry};
use crate::undo::{self, Job};
use crate::win;
use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::PropertiesSystem::PSGetPropertyKeyFromName;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, IUnknown, Interface, PCSTR, PCWSTR, PSTR, Ref, Result, implement, w};

/// Something to do with files, by their paths.
pub enum Do {
    Open(Vec<String>),
    Menu(Vec<String>, String), // of these, or if there are none of the folder
    Verb(Vec<String>, &'static str, bool), // with Shift
    Paste(String),
    Folder(String), // a new one in this
    Rename(String, String),
    Drag(Vec<String>),
    Window(String),
    Command(String, String), // typed as the address, in this folder
    Turn(bool), // undo, or do again
    Pin(String, bool),
    Close,
}

/// What the window does after it.
pub enum After { Nothing, Go(String), Tab(String), Rename, New, Pins }

/// Where something lands to be pinned instead of being moved.
pub const PINS: &str = "::pins";

struct Id(*mut ITEMIDLIST);
impl Id {
    fn new(path: &str) -> Result<Id> {
        let mut id = std::ptr::null_mut();
        unsafe { SHParseDisplayName(&HSTRING::from(path), None, &mut id, 0, None)? };
        Ok(Id(id))
    }
}
impl Drop for Id {
    fn drop(&mut self) { unsafe { CoTaskMemFree(Some(self.0 as _)) } }
}

fn item(path: &str) -> Result<IShellItem> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(path), None) }
}

fn of_items<T: Interface>(paths: &[String], what: &windows::core::GUID) -> Result<T> {
    let ids: Vec<Id> = paths.iter().map(|p| Id::new(p)).collect::<Result<_>>()?;
    let ids: Vec<*const ITEMIDLIST> = ids.iter().map(|i| i.0 as _).collect();
    unsafe { SHCreateShellItemArrayFromIDLists(&ids)?.BindToHandler(None, what) }
}

/// The menu of the empty place in a folder, or what takes things dropped there.
fn of_folder<T: Interface>(h: HWND, path: &str) -> Result<T> {
    unsafe { item(path)?.BindToHandler::<_, IShellFolder>(None, &BHID_SFObject)?.CreateViewObject(h) }
}

thread_local!(static MENU: RefCell<Option<IContextMenu>> = const { RefCell::new(None) });
const FIRST: u32 = 100;

/// Parts of an open menu are drawn by the programs that added them.
pub fn menu_message(msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if !matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) { return None }
    let m = MENU.with_borrow(|m| m.clone())?;
    let mut r = LRESULT(0);
    unsafe {
        match m.cast::<IContextMenu3>() {
            Ok(m) => m.HandleMenuMsg2(msg, wp, lp, Some(&mut r)).ok()?,
            _ => m.cast::<IContextMenu2>().ok()?.HandleMenuMsg(msg, wp, lp).ok()?,
        }
    }
    Some(r)
}

fn invoke(h: HWND, m: &IContextMenu, what: core::result::Result<u32, &str>, dir: &str, shift: bool) -> Result<()> {
    let (small, wide, dir) = (std::ffi::CString::new(what.err().unwrap_or("")).unwrap(), HSTRING::from(what.err().unwrap_or("")), HSTRING::from(dir));
    let mut p = POINT::default();
    unsafe { _ = GetCursorPos(&mut p) };
    let c = CMINVOKECOMMANDINFOEX { cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32, hwnd: h, nShow: SW_SHOWNORMAL.0, ptInvoke: p,
        fMask: 0x4000 | 0x100000 | CMIC_MASK_PTINVOKE | if shift { CMIC_MASK_SHIFT_DOWN } else { 0 }, // wide letters; it may go on by itself
        lpVerb: what.map_or(PCSTR(small.as_ptr() as _), |id| PCSTR(id as usize as _)), lpVerbW: what.map_or(PCWSTR(wide.as_ptr()), |id| PCWSTR(id as usize as _)),
        lpDirectoryW: PCWSTR(dir.as_ptr()), ..Default::default() };
    unsafe { m.InvokeCommand(&c as *const _ as _) }
}

fn verb(h: HWND, m: IContextMenu, verb: &str, shift: bool) -> Result<()> {
    unsafe {
        let menu = CreatePopupMenu()?; // some only know their verbs after this
        let done = m.QueryContextMenu(menu, 0, FIRST, 0x7FFF, CMF_NORMAL).ok().and_then(|_| invoke(h, &m, Err(verb), "", shift));
        _ = DestroyMenu(menu);
        done
    }
}

fn menu(h: HWND, paths: &[String], dir: &str) -> Result<After> {
    let m: IContextMenu = if paths.is_empty() { of_folder(h, dir)? } else { of_items(paths, &BHID_SFUIObject)? };
    unsafe {
        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
        let menu = CreatePopupMenu()?;
        m.QueryContextMenu(menu, 0, FIRST, 0x7FFF, CMF_NORMAL | CMF_CANRENAME | if shift { CMF_EXTENDEDVERBS } else { 0 }).ok()?;
        let verb_of = |id: u32| {
            let mut name = [0u16; 80];
            _ = m.GetCommandString((id - FIRST) as usize, GCS_VERBW, None, PSTR(name.as_mut_ptr() as _), 80);
            String::from_utf16_lossy(&name).split('\0').next().unwrap_or("").to_lowercase()
        };
        // pinning is ours: also for files, and in the order one likes
        if let [one] = paths {
            for i in (0..GetMenuItemCount(Some(menu))).rev() {
                let id = GetMenuItemID(menu, i);
                if (FIRST..0x7FFF).contains(&id) && ["pintohome", "unpinfromhome", "pintohomefile", "unpinfromhomefile"].contains(&verb_of(id).as_str()) { _ = DeleteMenu(menu, i as u32, MF_BYPOSITION) }
            }
            if std::path::Path::new(one).exists() {
                let (t, icon) = if is_pinned(one) { ("Unpin from Quick access", '\u{E77A}') } else { ("Pin to Quick access", '\u{E718}') };
                crate::menus::add(menu, 1, 1, t, icon);
            }
        }
        MENU.set(Some(m.clone()));
        let mut p = POINT::default();
        _ = GetCursorPos(&mut p);
        let pick = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, None, h, None).0 as u32;
        MENU.set(None);
        let mut done = Ok(After::Nothing);
        if pick == 1 {
            pin(&paths[0], !is_pinned(&paths[0]));
            done = Ok(After::Pins);
        }
        if pick >= FIRST {
            let name = verb_of(pick);
            let folder = paths.len() == 1 && std::path::Path::new(&paths[0]).is_dir();
            done = match name.as_str() {
                "rename" => Ok(After::Rename),
                "delete" if !shift && !paths.is_empty() => { undo::start(Job::Delete(paths.to_vec())); Ok(After::Nothing) }
                "paste" if paths.is_empty() || folder => paste(h, paths.first().map_or(dir, |p| p)).map(|_| After::Nothing),
                "open" | "explore" if folder => Ok(After::Go(paths[0].clone())),
                "opennewtab" if folder => Ok(After::Tab(paths[0].clone())),
                "opennewwindow" | "opennewprocess" if folder => { win::files(&paths[0]); Ok(After::Nothing) }
                _ => {
                    let plain = !paths.is_empty() || ["paste", "pastelink", "properties", "undo", "redo"].contains(&name.as_str());
                    invoke(h, &m, Ok(pick - FIRST), dir, shift).map(|_| if plain { After::Nothing } else { After::New })
                }
            };
        }
        _ = DestroyMenu(menu);
        done
    }
}

/// A folder a shortcut leads to.
fn behind(path: &str) -> Option<String> {
    if !path.to_lowercase().ends_with(".lnk") { return None }
    unsafe {
        let l: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        l.cast::<IPersistFile>().ok()?.Load(&HSTRING::from(path), STGM_READ).ok()?;
        let mut b = [0u16; 1024];
        l.GetPath(&mut b, std::ptr::null_mut(), 0).ok()?;
        let to = String::from_utf16_lossy(&b).trim_end_matches('\0').to_string();
        std::path::Path::new(&to).is_dir().then_some(to)
    }
}

/// Files something holds that is dragged or on the clipboard. None if some of it is not a file, like a mail.
fn paths_in(d: &IDataObject) -> Option<Vec<String>> {
    unsafe {
        let all: IShellItemArray = SHCreateShellItemArrayFromDataObject(d).ok()?;
        (0..all.GetCount().ok()?).map(|i| {
            let p = all.GetItemAt(i).ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            let t = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as _));
            t.filter(|t| std::path::Path::new(t).exists())
        }).collect::<Option<Vec<_>>>().filter(|v| !v.is_empty())
    }
}

/// Whether it was cut, or only copied.
fn was_cut(d: &IDataObject) -> bool {
    unsafe {
        let f = FORMATETC { cfFormat: RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        let Ok(mut m) = d.GetData(&f) else { return false };
        let p = GlobalLock(m.u.hGlobal) as *const u32;
        let how = if p.is_null() { 0 } else { *p };
        _ = GlobalUnlock(m.u.hGlobal);
        ReleaseStgMedium(&mut m);
        how & 3 == 2
    }
}

fn paste(h: HWND, dir: &str) -> Result<()> {
    let data = unsafe { OleGetClipboard()? };
    match paths_in(&data) {
        Some(p) => undo::start(if was_cut(&data) { Job::Move(p, dir.into(), clipboard()) } else { Job::Copy(p, dir.into()) }),
        None => verb(h, of_folder(h, dir)?, "paste", false)?,
    }
    Ok(())
}

/// Runs what was typed like the address line of Explorer does: "cmd" opens in the folder that is shown.
fn command(h: HWND, text: &str, dir: &str) {
    let t = text.trim();
    let (what, rest) = match t.strip_prefix('"') { Some(r) => r.split_once('"').unwrap_or((r, "")), None => t.split_once(' ').unwrap_or((t, "")) };
    let dir = if dir.is_empty() { std::env::var("USERPROFILE").unwrap_or_default() } else { dir.into() };
    unsafe { ShellExecuteW(Some(h), None, &HSTRING::from(what), &HSTRING::from(rest.trim()), &HSTRING::from(dir), SW_SHOWNORMAL) };
}

pub fn run(h: HWND, what: Do) -> After {
    let mut after = After::Nothing;
    let done = (|| -> Result<()> {
        match what {
            Do::Open(all) => for p in all {
                if let Some(to) = behind(&p) { after = After::Go(to); continue }
                let dir = std::path::Path::new(&p).parent().map_or(String::new(), |d| d.to_string_lossy().into_owned());
                unsafe { ShellExecuteW(Some(h), None, &HSTRING::from(&p), None, &HSTRING::from(dir), SW_SHOWNORMAL) };
            },
            Do::Menu(paths, dir) => after = menu(h, &paths, &dir)?,
            Do::Verb(paths, "delete", false) => undo::start(Job::Delete(paths)),
            Do::Turn(back) => undo::start(if back { Job::Undo } else { Job::Redo }),
            Do::Command(text, dir) => command(h, &text, &dir),
            Do::Pin(path, on) => { pin(&path, on); after = After::Pins }
            Do::Verb(paths, v, shift) => verb(h, of_items(&paths, &BHID_SFUIObject)?, v, shift)?,
            Do::Paste(dir) => paste(h, &dir)?,
            Do::Folder(dir) => {
                let name = (1..).map(|n| if n == 1 { "New folder".to_string() } else { format!("New folder ({n})") }).find(|n| !std::path::Path::new(&dir).join(n).exists()).unwrap();
                undo::start(Job::Folder(dir, name));
            }
            Do::Rename(path, name) => undo::start(Job::Rename(path, name)),
            Do::Drag(paths) => {
                let data: IDataObject = of_items(&paths, &BHID_DataObject)?;
                DRAGGED.set(paths);
                let done = unsafe { SHDoDragDrop(Some(h), &data, None, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK) };
                DRAGGED.take();
                done?;
            }
            Do::Window(path) => win::files(&path),
            Do::Close => unsafe { PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0))? },
        }
        Ok(())
    })();
    if let Err(e) = done && e.code().0 as u32 != 0x80270000 { // the user said no
        win::note(&format!("files: {e}"));
    }
    after
}

// ---- pinned folders, the clipboard, changes

fn pins_file() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("squeegee-places.txt")
}

/// Our own list, also of what is not there right now. Until something is pinned, moved or taken away it is the one of Windows.
fn pin_list() -> Vec<String> {
    match std::fs::read_to_string(pins_file()) {
        Ok(t) => t.lines().filter(|l| !l.is_empty()).map(String::from).collect(),
        _ => windows_pins().into_iter().map(|e| e.path).collect(),
    }
}

fn save_pins(v: &[String]) {
    if let Err(e) = std::fs::write(pins_file(), v.join("\n")) { win::note(&format!("could not save the pinned places: {e}")) }
}

pub fn is_pinned(path: &str) -> bool {
    pin_list().iter().any(|p| p.eq_ignore_ascii_case(path))
}

pub fn pin(path: &str, on: bool) {
    let mut v = pin_list();
    v.retain(|p| !p.eq_ignore_ascii_case(path));
    if on { v.push(path.into()) }
    save_pins(&v);
}

/// These are in a new order. The ones that are not there right now keep their places.
pub fn order_pins(new: &[String]) {
    let (mut v, mut n) = (pin_list(), new.iter());
    v.iter_mut().filter(|p| new.contains(p)).for_each(|p| if let Some(n) = n.next() { *p = n.clone() });
    save_pins(&v);
}

/// What is pinned to our Quick access and is there: folders and files.
pub fn pinned() -> Vec<Entry> {
    if !pins_file().exists() { return windows_pins() }
    pin_list().into_iter().filter_map(|p| {
        let at = std::path::Path::new(&p);
        let m = at.metadata().ok()?;
        let mut e = files::place(at.file_name().map_or(p.clone(), |n| n.to_string_lossy().into_owned()), p.clone());
        if !m.is_dir() { (e.dir, e.attr, e.size) = (false, 0, m.len()) }
        Some(e)
    }).collect()
}

/// The folders pinned to Quick Access of Windows.
fn windows_pins() -> Vec<Entry> {
    let read = || -> Result<Vec<Entry>> {
        let (mut v, mut key) = (vec![], PROPERTYKEY::default());
        unsafe {
            PSGetPropertyKeyFromName(w!("System.Home.IsPinned"), &mut key)?;
            let all: IEnumShellItems = item("shell:::{3936E9E4-D92C-4EEE-A85A-BC16D5EA0819}")?.BindToHandler(None, &BHID_EnumItems)?;
            loop {
                let mut one = [None];
                _ = all.Next(&mut one, None);
                let Some(i) = one[0].take() else { break };
                if !i.cast::<IShellItem2>()?.GetBool(&key).is_ok_and(|b| b.as_bool()) { continue }
                let text = |how| i.GetDisplayName(how).ok().map(|p| { let t = p.to_string().unwrap_or_default(); CoTaskMemFree(Some(p.0 as _)); t });
                if let (Some(name), Some(path)) = (text(SIGDN_NORMALDISPLAY), text(SIGDN_FILESYSPATH)) { v.push(files::place(name, path)) }
            }
        }
        Ok(v)
    };
    let v = read().unwrap_or_default();
    if !v.is_empty() { return v }
    let user = std::env::var("USERPROFILE").unwrap_or_default();
    ["Desktop", "Downloads", "Documents", "Pictures", "Music", "Videos"].iter().map(|n| files::place(n.to_string(), format!("{user}\\{n}"))).filter(|e| std::path::Path::new(&e.path).is_dir()).collect()
}

/// Changes whenever something is copied.
pub fn clipboard() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn can_paste() -> bool {
    unsafe { IsClipboardFormatAvailable(15).is_ok() || IsClipboardFormatAvailable(RegisterClipboardFormatW(w!("FileGroupDescriptorW"))).is_ok() } // files, also from a mail or an archive
}

/// Hears of changes in this folder from now on, and no more of those of `old`.
pub fn watch(h: HWND, old: u32, path: &str) -> u32 {
    unsafe {
        if old != 0 { _ = SHChangeNotifyDeregister(old) }
        let Some(id) = Id::new(path).ok().filter(|_| !path.is_empty() && !h.is_invalid()) else { return 0 };
        let e = SHChangeNotifyEntry { pidl: id.0, fRecursive: false.into() };
        SHChangeNotifyRegister(h, SHCNRF_InterruptLevel | SHCNRF_ShellLevel | SHCNRF_NewDelivery, SHCNE_DISKEVENTS.0 as i32, CHANGED, 1, &e)
    }
}

pub fn heard(wp: WPARAM, lp: LPARAM) {
    unsafe {
        let l = SHChangeNotification_Lock(HANDLE(wp.0 as _), lp.0 as u32, None, None);
        if !l.is_invalid() { _ = SHChangeNotification_Unlock(l) }
    }
}

// ---- dropping here

thread_local!(static DRAGGED: RefCell<Vec<String>> = const { RefCell::new(vec![]) }); // from this window

#[implement(IDropTarget, Agile = false)]
struct Catch { right: Cell<bool>, h: HWND, data: RefCell<Option<IDataObject>>, to: RefCell<Option<(String, IDropTarget)>>, picture: Option<IDropTargetHelper>, may: Cell<DROPEFFECT> }

// Windows calls it only on the thread of its window, and it is not handed to any other (Agile = false)
unsafe impl Send for Catch {}
unsafe impl Sync for Catch {}

impl Catch {
    /// Hands over to the folder below the mouse; that one knows whether to copy or to move.
    fn over(&self, keys: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let path = files::folder_at(POINT { x: p.x, y: p.y });
        if path.as_deref() == Some(PINS) {
            if let Some((_, old)) = self.to.take() { unsafe { _ = old.DragLeave() } }
            let may = self.may.get();
            unsafe { *effect = if may.contains(DROPEFFECT_LINK) { DROPEFFECT_LINK } else { DROPEFFECT(may.0 & DROPEFFECT_COPY.0) } };
            *self.to.borrow_mut() = None;
            return Ok(());
        }
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        // something of this folder over this folder stays where it is
        let path = path.filter(|p| DRAGGED.with_borrow(|d| !d.iter().any(|d| d == p || (!ctrl && std::path::Path::new(d).parent().is_some_and(|d| d == std::path::Path::new(p))))));
        let mut to = self.to.borrow_mut();
        unsafe {
            if to.as_ref().map(|t| &t.0) != path.as_ref() {
                if let Some((_, old)) = to.take() { _ = old.DragLeave() }
                if let (Some(p2), Some(data)) = (path, self.data.borrow().as_ref()) && let Ok(t) = of_folder::<IDropTarget>(self.h, &p2) {
                    let mut e = self.may.get();
                    if t.DragEnter(data, keys, *p, &mut e).is_ok() { *to = Some((p2, t)) }
                }
            }
            match to.as_ref() { Some((_, t)) => t.DragOver(keys, *p, effect), None => { *effect = DROPEFFECT_NONE; Ok(()) } }
        }
    }
}

impl IDropTarget_Impl for Catch_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        *self.data.borrow_mut() = data.cloned();
        unsafe {
            self.may.set(*effect);
            self.right.set(keys.0 & 2 != 0);
            let done = self.over(keys, p, effect);
            if let (Some(i), Some(d)) = (&self.picture, data.as_ref()) { _ = i.DragEnter(self.h, d, &POINT { x: p.x, y: p.y }, *effect) }
            done
        }
    }
    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let done = self.over(keys, p, effect);
        if let Some(i) = &self.picture { unsafe { _ = i.DragOver(&POINT { x: p.x, y: p.y }, *effect) } }
        done
    }
    fn DragLeave(&self) -> Result<()> {
        if let Some((_, t)) = self.to.take() { unsafe { _ = t.DragLeave() } }
        if let Some(i) = &self.picture { unsafe { _ = i.DragLeave() } }
        self.data.take();
        Ok(())
    }
    fn Drop(&self, data: Ref<IDataObject>, keys: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        unsafe {
            if let (Some(i), Some(d)) = (&self.picture, data.as_ref()) { _ = i.Drop(d, &POINT { x: p.x, y: p.y }, *effect) }
            let at = files::folder_at(POINT { x: p.x, y: p.y });
            let to = self.to.take();
            self.data.take();
            let files = data.as_ref().and_then(paths_in);
            if let (Some(PINS), Some(files)) = (at.as_deref(), &files) {
                files.iter().filter(|f| !is_pinned(f)).for_each(|f| pin(f, true));
                files::pins_changed();
                return Ok(());
            }
            // copying and moving is done by ourselves, so it can be undone. The right button asks what to do, a link is made by the shell
            if let (Some((path, t)), Some(files), false) = (&to, files, self.right.get()) {
                let mut e = self.may.get();
                _ = t.DragOver(keys, *p, &mut e);
                if e == DROPEFFECT_COPY || e == DROPEFFECT_MOVE {
                    _ = t.DragLeave();
                    undo::start(if e == DROPEFFECT_MOVE { Job::Move(files, path.clone(), 0) } else { Job::Copy(files, path.clone()) });
                    *effect = if e == DROPEFFECT_MOVE { DROPEFFECT_NONE } else { e }; // or the other side would delete them as well
                    return Ok(());
                }
            }
            match (to, data.as_ref()) { (Some((_, t)), Some(d)) => t.Drop(d, keys, *p, effect), _ => { *effect = DROPEFFECT_NONE; Ok(()) } }
        }
    }
}

pub fn accept(h: HWND) {
    unsafe {
        let t: IDropTarget = Catch { right: Cell::new(false), h, data: RefCell::new(None), to: RefCell::new(None), picture: CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok(), may: Cell::new(DROPEFFECT_NONE) }.into();
        _ = RegisterDragDrop(h, &t);
    }
}

/// Files over the bar: it comes up, waiting on an app brings that to the front, and dropping them on it opens them there.
#[implement(IDropTarget, Agile = false)]
struct Bar { h: HWND, files: RefCell<Vec<String>>, on: Cell<Option<(usize, Instant)>>, picture: Option<IDropTargetHelper> }

// like Catch
unsafe impl Send for Bar {}
unsafe impl Sync for Bar {}

impl Bar {
    fn over(&self, p: &POINTL, effect: *mut DROPEFFECT) -> Option<String> {
        let app = crate::held(self.h, Some(p.x));
        let exe = app.as_ref().and_then(|a| a.1.clone()).filter(|_| !self.files.borrow().is_empty());
        let may = unsafe { *effect };
        let kind = [DROPEFFECT_COPY, DROPEFFECT_LINK].into_iter().find(|k| may.contains(*k)).filter(|_| exe.is_some());
        unsafe { *effect = kind.unwrap_or(DROPEFFECT_NONE) };
        match (self.on.get(), app) {
            (Some((i, since)), Some((now, _, window))) if i == now => if since.elapsed().as_millis() > 700 && let Some(w) = window {
                self.on.set(Some((i, Instant::now() + std::time::Duration::from_secs(3600)))); // once is enough
                crate::win::focus(w);
            },
            (_, now) => self.on.set(now.map(|a| (a.0, Instant::now()))),
        }
        exe.filter(|_| kind.is_some())
    }
}

impl IDropTarget_Impl for Bar_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        *self.files.borrow_mut() = data.as_ref().and_then(paths_in).unwrap_or_default();
        self.on.set(None);
        self.over(p, effect);
        if let (Some(i), Some(d)) = (&self.picture, data.as_ref()) { unsafe { _ = i.DragEnter(self.h, d, &POINT { x: p.x, y: p.y }, *effect) } }
        Ok(())
    }
    fn DragOver(&self, _: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.over(p, effect);
        if let Some(i) = &self.picture { unsafe { _ = i.DragOver(&POINT { x: p.x, y: p.y }, *effect) } }
        Ok(())
    }
    fn DragLeave(&self) -> Result<()> {
        if let Some(i) = &self.picture { unsafe { _ = i.DragLeave() } }
        crate::held(self.h, None);
        Ok(())
    }
    fn Drop(&self, data: Ref<IDataObject>, _: MODIFIERKEYS_FLAGS, p: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        let exe = self.over(p, effect);
        if let (Some(i), Some(d)) = (&self.picture, data.as_ref()) { unsafe { _ = i.Drop(d, &POINT { x: p.x, y: p.y }, *effect) } }
        crate::held(self.h, None);
        if let Some(exe) = exe { crate::win::open_with(exe, self.files.take()) }
        Ok(())
    }
}

pub fn accept_on_bar(h: HWND) {
    unsafe {
        let t: IDropTarget = Bar { h, files: RefCell::new(vec![]), on: Cell::new(None), picture: CoCreateInstance(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok() }.into();
        if let Err(e) = RegisterDragDrop(h, &t) { crate::win::note(&format!("files cannot be dropped on the bar: {e}")) }
    }
}

// ---- begin and end

/// Copying goes on in threads of the shell. Each holds on to this, so we know when the last one is done.
#[implement(IPersist)]
struct Alive;
impl IPersist_Impl for Alive_Impl {
    fn GetClassID(&self) -> Result<windows::core::GUID> { Err(E_NOTIMPL.into()) }
}
struct Shared(IUnknown);
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}
static ALIVE: OnceLock<Shared> = OnceLock::new();

fn holders() -> u32 {
    ALIVE.get().map_or(0, |a| unsafe { (a.0.vtable().AddRef)(a.0.as_raw()); (a.0.vtable().Release)(a.0.as_raw()) })
}

pub fn begin() {
    unsafe {
        _ = OleInitialize(None);
        let a: IPersist = Alive.into();
        let a: IUnknown = a.into();
        SHSetInstanceExplorer(&a);
        _ = ALIVE.set(Shared(a));
    }
}

pub fn finish(h: HWND) {
    unsafe {
        _ = RevokeDragDrop(h);
        _ = OleFlushClipboard(); // what was copied can still be pasted when we are gone
    }
}

pub fn end() {
    let mut m = MSG::default();
    while holders() > 1 || undo::busy() {
        unsafe {
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { _ = TranslateMessage(&m); DispatchMessageW(&m); }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renames, makes a folder, copies and pastes with the shell, in a folder of our own.
    #[test]
    fn the_shell_does_the_work() {
        let _one = undo::ONE.lock().unwrap();
        begin();
        let d = std::env::temp_dir().join(format!("squeegee-shell-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&d); // of an earlier run of this test
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("one.txt"), "1").unwrap();
        let p = |n: &str| d.join(n).to_string_lossy().into_owned();
        run(HWND::default(), Do::Rename(p("one.txt"), "two.txt".into()));
        undo::wait();
        for _ in 0..2 { run(HWND::default(), Do::Folder(p("").trim_end_matches('\\').into())); undo::wait() }
        assert!(d.join("two.txt").exists() && !d.join("one.txt").exists() && d.join("New folder").is_dir() && d.join("New folder (2)").is_dir());
        assert!(crate::opens_files("C:\\Program Files\\GIMP 3\\bin\\gimp.exe") && !crate::opens_files("C:\\Windows\\explorer.exe") && !crate::opens_files(""));
        assert!(of_items::<IContextMenu>(&[p("two.txt"), p("New folder")], &BHID_SFUIObject).is_ok() && of_folder::<IDropTarget>(HWND::default(), &p("New folder")).is_ok());
        assert_eq!(holders(), 1);
        // pinned: a file too, in the order one likes, and what is gone now keeps its place
        save_pins(&[p("New folder"), p("gone"), p("two.txt")]);
        order_pins(&[p("two.txt"), p("New folder")]);
        assert_eq!(pin_list(), [p("two.txt"), p("gone"), p("New folder")]);
        assert_eq!(pinned().iter().map(|e| (e.name.as_str(), e.dir)).collect::<Vec<_>>(), [("two.txt", false), ("New folder", true)]);
        pin(&p("two.txt"), false);
        assert!(!is_pinned(&p("two.txt")) && is_pinned(&p("NEW folder")));
        std::fs::remove_file(pins_file()).unwrap();
        std::fs::remove_dir_all(&d).unwrap();
    }
}
