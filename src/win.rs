//! Everything that asks Windows for something: icons, open windows, wallpaper, status, taskbar.
use crate::glass::Image;
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation, NetworkStatusChangedEventHandler};
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::*;
use windows::Win32::Graphics::{Dwm::*, Gdi::*, Imaging::*};
use windows::Win32::Media::Audio::{Endpoints::IAudioEndpointVolume, *};
use windows::Win32::Devices::Display::*;
use windows::Win32::Storage::{EnhancedStorage::*, FileSystem::*, Xps::{PRINT_WINDOW_FLAGS, PrintWindow}};
use windows::Win32::System::Com::{StructuredStorage::PropVariantToStringAlloc, *};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::{DataExchange::*, Memory::*};
use windows::Win32::System::{Diagnostics::Debug::*, IO::DeviceIoControl, Power::*, Threading::*};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{PropertiesSystem::*, *};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, Interface, PWSTR, Result, w};

pub unsafe fn take(p: PWSTR) -> String {
    unsafe {
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as _));
        s
    }
}

fn header(w: i32, h: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top row first
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    }
}

/// A bitmap Windows can read, for putting pixels on screen and for drawing text.
pub struct Surface {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    pub w: i32,
    pub h: i32,
}

impl Surface {
    pub fn new(w: i32, h: i32) -> Self {
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            let dc = CreateCompatibleDC(None);
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(dc), &header(w, h), DIB_RGB_COLORS, &mut bits, None, 0).expect("bitmap");
            let old = SelectObject(dc, bmp.into());
            Surface { dc, bmp, old, bits: bits as _, w, h }
        }
    }
    fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }
    /// Shows `img` as the window's whole content, per-pixel transparency included.
    pub fn present(&mut self, hwnd: HWND, img: &Image, x: i32, y: i32) {
        self.present_at(hwnd, img, x, y, 255);
    }
    pub fn present_at(&mut self, hwnd: HWND, img: &Image, x: i32, y: i32, alpha: u8) {
        if img.px.len() != self.pixels().len() {
            return note(&format!("left out a picture of {} x {} for {} x {}", img.w, img.h, self.w, self.h)); // better than ending the bar
        }
        self.pixels().copy_from_slice(&img.px);
        self.show(hwnd, x, y, alpha);
    }
    /// Shows the last image again, somewhere else or more see-through.
    pub fn show(&self, hwnd: HWND, x: i32, y: i32, alpha: u8) {
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, SourceConstantAlpha: alpha, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
        unsafe {
            _ = UpdateLayeredWindow(hwnd, None, Some(&POINT { x, y }), Some(&SIZE { cx: self.w, cy: self.h }),
                Some(self.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            _ = DeleteObject(self.bmp.into());
            _ = DeleteDC(self.dc);
        }
    }
}

/// Classic menus of this process are dark when Windows is. Their icons are cut out for the glass ones, and a light menu leaves light edges on them.
pub fn dark_menus() {
    unsafe {
        let Ok(m) = windows::Win32::System::LibraryLoader::LoadLibraryW(w!("uxtheme.dll")) else { return };
        // SetPreferredAppMode has no name, only this number, since 2019. File Explorer itself uses it.
        if let Some(f) = windows::Win32::System::LibraryLoader::GetProcAddress(m, windows::core::PCSTR(135 as _)) {
            let f: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
            f(1);
        }
    }
}

/// What a window looks like, also when it is too see-through to be seen.
pub fn shot(hwnd: HWND, w: i32, h: i32) -> Image {
    let mut s = Surface::new(w, h);
    unsafe { _ = (PrintWindow(hwnd, s.dc, PRINT_WINDOW_FLAGS(2)), GdiFlush()) }; // 2 = PW_RENDERFULLCONTENT
    Image { w: s.w, h: s.h, px: s.pixels().to_vec() }
}

/// The window with the desktop icons.
pub fn desktop() -> Option<HWND> {
    unsafe {
        let has = |h: HWND| FindWindowExW(Some(h), None, w!("SHELLDLL_DefView"), None).is_ok();
        let shell = GetShellWindow();
        if has(shell) {
            return Some(shell);
        }
        let mut last = None;
        while let Ok(h) = FindWindowExW(None, last, w!("WorkerW"), None) {
            if has(h) {
                return Some(h);
            }
            last = Some(h);
        }
        None
    }
}

/// The list of icons on the desktop, unless they are switched off.
pub fn desktop_icons() -> Option<HWND> {
    unsafe {
        let view = FindWindowExW(Some(desktop()?), None, w!("SHELLDLL_DefView"), None).ok()?;
        FindWindowExW(Some(view), None, w!("SysListView32"), None).ok().filter(|h| IsWindowVisible(*h).as_bool())
    }
}

/// The desktop with its icons on this part of the screen, `shrink` times smaller. None without icons: then the wallpaper says it all.
pub fn desk(area: RECT, shrink: i32) -> Option<Image> {
    desktop_icons()?;
    let (desk, mut r) = (desktop()?, RECT::default());
    unsafe { GetWindowRect(desk, &mut r).ok()? };
    let (w, h) = (area.right - area.left, area.bottom - area.top);
    let (all, mut small) = (Surface::new(r.right - r.left, r.bottom - r.top), Surface::new(w / shrink, h / shrink));
    unsafe {
        PrintWindow(desk, all.dc, PRINT_WINDOW_FLAGS(2)).ok().ok()?;
        SetStretchBltMode(small.dc, HALFTONE);
        StretchBlt(small.dc, 0, 0, small.w, small.h, Some(all.dc), area.left - r.left, area.top - r.top, w, h, SRCCOPY).ok().ok()?;
        _ = GdiFlush();
    }
    let img = Image { w: small.w, h: small.h, px: small.pixels().iter().map(|p| p | 0xFF000000).collect() };
    img.px.iter().any(|p| *p != 0xFF000000).then_some(img) // black: Explorer is only just starting
}

/// The accent colour of Windows at full brightness.
pub fn accent() -> [f32; 3] {
    let (mut c, mut mixed) = (0u32, BOOL::default());
    _ = unsafe { DwmGetColorizationColor(&mut c, &mut mixed) };
    let c = [c >> 16 & 255, c >> 8 & 255, c & 255].map(|v| v as f32);
    let most = c[0].max(c[1]).max(c[2]).max(1.0);
    c.map(|v| v / most)
}

/// Text as a coverage mask. White on black, so any channel is the coverage.
pub fn text(s: &str, face: &str, px: f32, weight: i32) -> Image {
    let t: Vec<u16> = s.encode_utf16().collect();
    unsafe {
        let font = CreateFontW(-px.round() as i32, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, &HSTRING::from(face));
        let probe = Surface::new(1, 1);
        let old = SelectObject(probe.dc, font.into());
        let mut size = SIZE::default();
        _ = GetTextExtentPoint32W(probe.dc, &t, &mut size);
        SelectObject(probe.dc, old);
        let mut s = Surface::new(size.cx, size.cy);
        let old = SelectObject(s.dc, font.into());
        SetTextColor(s.dc, COLORREF(0xFFFFFF));
        SetBkMode(s.dc, TRANSPARENT);
        _ = TextOutW(s.dc, 0, 0, &t);
        _ = GdiFlush();
        SelectObject(s.dc, old);
        _ = DeleteObject(font.into());
        Image { w: s.w, h: s.h, px: s.pixels().to_vec() }
    }
}

fn shell_item(name: &str) -> Result<IShellItem2> {
    unsafe { SHCreateItemFromParsingName(&HSTRING::from(name), None) }
}

/// Icon of a file, shortcut or `shell:AppsFolder\...` app.
pub fn icon(name: &str, size: i32) -> Option<Image> {
    // Asked for more than an app has, Windows puts its small icon inside a thin square frame. Smaller sizes have none.
    let sizes = [size, 64, 48, 32];
    sizes.iter().filter(|s| **s <= size).filter_map(|s| icon_at(name, *s)).find(|i| !i.is_framed()).or_else(|| icon_at(name, size))
}

/// A small picture of what is in a file, at most this large.
pub fn thumbnail(path: &str, size: i32) -> Option<Image> {
    picture_of(path, size, SIIGBF_THUMBNAILONLY)
}

fn icon_at(name: &str, size: i32) -> Option<Image> {
    picture_of(name, size, SIIGBF_ICONONLY)
}

fn picture_of(name: &str, size: i32, how: SIIGBF) -> Option<Image> {
    unsafe {
        let factory: IShellItemImageFactory = shell_item(name).ok()?.cast().ok()?;
        let bmp = factory.GetImage(SIZE { cx: size, cy: size }, how).ok()?;
        let mut info = BITMAP::default();
        GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as _));
        let mut img = Image::new(info.bmWidth, info.bmHeight);
        let s = Surface::new(1, 1);
        GetDIBits(s.dc, bmp, 0, img.h as u32, Some(img.px.as_mut_ptr() as _), &mut header(img.w, img.h), DIB_RGB_COLORS);
        _ = DeleteObject(bmp.into());
        if img.px.iter().all(|p| p >> 24 == 0) {
            img.px.iter_mut().for_each(|p| *p |= 0xFF000000); // very old icons have no alpha
        }
        if img.is_straight() {
            img.premultiply();
        }
        Some(img)
    }
}

/// Copies an icon that may belong to another program, at its own size.
pub fn icon_pixels(icon: HICON) -> Option<Image> {
    unsafe {
        let mut info = ICONINFO::default();
        GetIconInfo(icon, &mut info).ok()?;
        let mut bmp = BITMAP::default();
        GetObjectW(info.hbmMask.into(), size_of::<BITMAP>() as i32, Some(&mut bmp as *mut _ as _));
        let (w, h) = (bmp.bmWidth, if info.hbmColor.is_invalid() { bmp.bmHeight / 2 } else { bmp.bmHeight });
        _ = DeleteObject(info.hbmMask.into());
        _ = DeleteObject(info.hbmColor.into());
        if !(1..=512).contains(&w) || !(1..=512).contains(&h) {
            return None;
        }
        let read = |flags| {
            let mut s = Surface::new(w, h);
            _ = DrawIconEx(s.dc, 0, 0, icon, w, h, 0, None, flags);
            _ = GdiFlush();
            Image { w, h, px: s.pixels().to_vec() }
        };
        let mut img = read(DI_NORMAL);
        if img.px.iter().all(|p| p >> 24 == 0) {
            let mask = read(DI_MASK); // old icon without alpha: black in the mask is solid
            img.px.iter_mut().zip(mask.px).for_each(|(p, m)| *p = if m & 0xFFFFFF == 0 { *p | 0xFF000000 } else { 0 });
        }
        Some(img)
    }
}

/// What is on the screen right now, `shrink` times smaller.
pub fn grab(x: i32, y: i32, w: i32, h: i32, shrink: i32) -> Image {
    unsafe {
        let mut s = Surface::new(w / shrink, h / shrink);
        let screen = GetDC(None);
        SetStretchBltMode(s.dc, HALFTONE);
        _ = StretchBlt(s.dc, 0, 0, s.w, s.h, Some(screen), x, y, w, h, SRCCOPY);
        ReleaseDC(None, screen);
        _ = GdiFlush();
        Image { w: s.w, h: s.h, px: s.pixels().iter().map(|p| p | 0xFF000000).collect() }
    }
}

/// Decodes a picture into a square, cutting off what does not fit.
pub fn picture(stream: &IStream, size: u32) -> Result<Image> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let frame = wic.CreateDecoderFromStream(stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?;
        let (mut w, mut h) = (0, 0);
        frame.GetSize(&mut w, &mut h)?;
        let k = size as f64 / w.min(h).max(1) as f64;
        let (w, h) = (((w as f64 * k).round() as u32).max(size), ((h as f64 * k).round() as u32).max(size));
        let conv = wic.CreateFormatConverter()?;
        conv.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(&conv, w, h, WICBitmapInterpolationModeFant)?;
        let mut img = Image::new(size as i32, size as i32);
        let rc = WICRect { X: ((w - size) / 2) as i32, Y: ((h - size) / 2) as i32, Width: size as i32, Height: size as i32 };
        scaler.CopyPixels(&rc, size * 4, std::slice::from_raw_parts_mut(img.px.as_mut_ptr() as *mut u8, img.px.len() * 4))?;
        Ok(img)
    }
}

/// Names and addresses of everything in a shell folder such as `shell:AppsFolder`.
pub fn folder_items(folder: &str, address: SIGDN) -> Vec<(String, String)> {
    let read = || -> Result<Vec<(String, String)>> {
        unsafe {
            let all: IEnumShellItems = shell_item(folder)?.BindToHandler(None, &BHID_EnumItems)?;
            let mut v = vec![];
            loop {
                let mut one = [None];
                if all.Next(&mut one, None).is_err() {
                    return Ok(v);
                }
                let Some(i) = one[0].take() else { return Ok(v) };
                if let (Ok(name), Ok(at)) = (i.GetDisplayName(SIGDN_NORMALDISPLAY), i.GetDisplayName(address)) {
                    v.push((take(name), take(at)));
                }
            }
        }
    };
    read().unwrap_or_default()
}

pub fn known_folder(id: &windows::core::GUID) -> Option<PathBuf> {
    unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok().map(|p| take(p).into()) }
}

/// Which app something belongs to: its Windows app id if it has one, and its exe path.
#[derive(Clone, Default, Debug)]
pub struct AppId {
    pub id: String,
    pub exe: String,
}

impl AppId {
    pub fn same(&self, o: &AppId) -> bool {
        if !self.id.is_empty() && !o.id.is_empty() {
            return self.id.eq_ignore_ascii_case(&o.id);
        }
        !self.exe.is_empty() && self.exe.eq_ignore_ascii_case(&o.exe)
    }
    /// Something ShellExecute and `icon` both understand.
    pub fn target(&self) -> String {
        let app = format!("shell:AppsFolder\\{}", self.id);
        if !self.id.is_empty() && shell_item(&app).is_ok() { app } else { self.exe.clone() }
    }
    pub fn name(&self) -> String {
        let target = self.target();
        let item = shell_item(&target).ok();
        let described = item.as_ref().filter(|_| target == self.exe)
            .and_then(|i| unsafe { i.GetString(&PKEY_FileDescription).ok().map(|p| take(p)) });
        described.filter(|s| !s.trim().is_empty())
            .or_else(|| item.and_then(|i| unsafe { i.GetDisplayName(SIGDN_NORMALDISPLAY).ok().map(|p| take(p)) }))
            .unwrap_or_default()
    }
}

fn app_model_id(store: &IPropertyStore) -> String {
    unsafe {
        store.GetValue(&PKEY_AppUserModel_ID).and_then(|v| PropVariantToStringAlloc(&v)).map(|p| take(p)).unwrap_or_default()
    }
}

/// Path of a running program, empty if Windows does not tell.
pub fn exe_of(pid: u32) -> String {
    let mut buf = [0u16; 1024];
    let mut n = buf.len() as u32;
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let found = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
        _ = CloseHandle(p);
        if found { String::from_utf16_lossy(&buf[..n as usize]) } else { String::new() }
    }
}

/// The app id of a program from the Store; many of those do not put it on their windows.
fn store_id(pid: u32) -> String {
    let mut buf = [0u16; 256];
    let mut n = buf.len() as u32;
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let found = windows::Win32::Storage::Packaging::Appx::GetApplicationUserModelId(p, &mut n, Some(PWSTR(buf.as_mut_ptr()))).is_ok();
        _ = CloseHandle(p);
        if found { String::from_utf16_lossy(&buf[..n as usize]).trim_end_matches('\0').into() } else { String::new() }
    }
}

pub fn app_of(hwnd: HWND) -> AppId {
    unsafe {
        let mut app = AppId::default();
        if let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) {
            app.id = app_model_id(&store);
        }
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        app.exe = exe_of(pid);
        if app.id.is_empty() && app.exe.to_ascii_lowercase().ends_with("\\windows\\explorer.exe") {
            app.id = "Microsoft.Windows.Explorer".into();
        }
        // only for files of Store apps: a terminal started by one inherits its id, and is still a terminal
        if app.id.is_empty() && app.exe.to_ascii_lowercase().contains("\\windowsapps\\") {
            app.id = store_id(pid);
        }
        app
    }
}

/// Windows that deserve a taskbar button, most recently used first.
pub fn open_windows() -> Vec<HWND> {
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid());
            let wanted = ex & WS_EX_APPWINDOW.0 != 0 || (!owned && ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) == 0);
            if wanted && IsWindowVisible(h).as_bool() && GetWindowTextLengthW(h) > 0 {
                let mut cloaked = 0u32;
                _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
                if cloaked == 0 {
                    (*(l.0 as *mut Vec<HWND>)).push(h);
                }
            }
        }
        true.into()
    }
    let mut v: Vec<HWND> = vec![];
    unsafe { _ = EnumWindows(Some(each), LPARAM(&mut v as *mut _ as isize)) };
    v
}

pub fn pins_folder() -> PathBuf {
    let base = std::env::var("APPDATA").unwrap_or_default();
    Path::new(&base).join(r"Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar")
}

/// Our own list of pinned apps, one target per line. It is there from the first time something is pinned or unpinned.
fn dock_file() -> PathBuf {
    std::env::current_exe().unwrap_or_default().with_file_name("squeegee-dock.txt")
}

/// Changes whenever the pinned apps do.
pub fn pins_stamp() -> Option<std::time::SystemTime> {
    std::fs::metadata(dock_file()).or_else(|_| std::fs::metadata(pins_folder())).and_then(|m| m.modified()).ok()
}

/// Which app a shortcut, an app of the Start menu or a program file stands for.
fn app_at(target: &str) -> AppId {
    let mut app = AppId::default();
    unsafe {
        if let Some(id) = target.strip_prefix("shell:AppsFolder\\") {
            app.id = id.into();
            app.exe = shell_item(target).and_then(|i| i.GetString(&PKEY_Link_TargetParsingPath)).map(|p| take(p)).unwrap_or_default();
        } else if target.to_ascii_lowercase().ends_with(".lnk") {
            if let Ok(s) = SHGetPropertyStoreFromParsingName::<_, _, IPropertyStore>(&HSTRING::from(target), None, GPS_DEFAULT) {
                app.id = app_model_id(&s);
            }
            if let Ok(link) = CoCreateInstance::<_, IShellLinkW>(&ShellLink, None, CLSCTX_INPROC_SERVER) {
                let mut buf = [0u16; 1024];
                if link.cast::<IPersistFile>().and_then(|p| p.Load(&HSTRING::from(target), STGM_READ)).is_ok()
                    && link.GetPath(&mut buf, std::ptr::null_mut(), 0).is_ok()
                {
                    app.exe = String::from_utf16_lossy(&buf).trim_end_matches('\0').to_string();
                }
            }
        } else {
            app.exe = target.into();
        }
    }
    app
}

/// Pinned apps: (name, target, app). Those of the Windows taskbar until our own list is there.
/// ponytail: Store apps pinned in Windows live in an undocumented registry blob and are not listed; pinned here they are.
pub fn pins() -> Vec<(String, String, AppId)> {
    let one = |target: String| {
        let app = app_at(&target);
        let link = Path::new(&target).extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        let name = if link { Path::new(&target).file_stem().unwrap_or_default().to_string_lossy().into_owned() } else { app.name() };
        (name, target, app)
    };
    if let Ok(t) = std::fs::read_to_string(dock_file()) {
        // an app that was uninstalled leaves the dock by itself
        return t.lines().filter(|l| shell_item(l).is_ok()).map(|l| one(l.into())).collect();
    }
    let links = std::fs::read_dir(pins_folder()).into_iter().flatten().flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")));
    let mut v: Vec<_> = links.map(|p| one(p.to_string_lossy().into_owned())).collect();
    v.sort_by_key(|p| p.0.to_lowercase());
    v
}

pub fn in_dock(target: &str) -> bool {
    let app = app_at(target);
    pins().iter().any(|p| p.1 == target || p.2.same(&app))
}

/// Pins an app to the dock or takes it off, and with `by` moves it that many places. The dock hears about it at once.
pub fn pin(target: &str, by: i32) {
    let (app, mut all) = (app_at(target), pins());
    match all.iter().position(|p| p.1 == target || p.2.same(&app)) {
        Some(i) if by != 0 => { let to = (i as i32 + by).clamp(0, all.len() as i32 - 1); all.swap(i, to as usize) }
        Some(i) => _ = all.remove(i),
        None => all.push((String::new(), target.into(), app)),
    }
    if let Err(e) = std::fs::write(dock_file(), all.into_iter().map(|p| p.1).collect::<Vec<_>>().join("\n")) {
        note(&format!("could not save the pinned apps: {e}"));
    }
    tell_bars(WM_TIMER, 1);
}

/// Posts to the bar on every screen, and to the widgets.
pub fn tell_bars(msg: u32, wp: usize) {
    for class in [crate::DOCK, crate::SIDE_DOCK, crate::widgets::HOST] {
        let mut last = None;
        while let Ok(h) = unsafe { FindWindowExW(None, last, class, None) } {
            unsafe { _ = PostMessageW(Some(h), msg, WPARAM(wp), LPARAM(0)) };
            last = Some(h);
        }
    }
}

/// Opens the folder a file is in, with the file selected.
pub fn show_in_folder(path: &str) {
    if crate::config::Config::load().folders == 1 {
        return files(&format!("/select,{path}"));
    }
    unsafe {
        let mut id = std::ptr::null_mut();
        if SHParseDisplayName(&HSTRING::from(path), None, &mut id, 0, None).is_ok() {
            _ = SHOpenFolderAndSelectItems(id, None, 0);
            CoTaskMemFree(Some(id as _));
        }
    }
}

/// A new window of our file browser.
pub fn files(what: &str) {
    _ = std::env::current_exe().and_then(|me| std::process::Command::new(me).args(["--files", what]).spawn());
}

/// Task Manager: ours or the one of Windows.
pub fn tasks() {
    if crate::config::Config::load().tasks == 1 {
        _ = std::env::current_exe().and_then(|me| std::process::Command::new(me).arg("--tasks").spawn());
    } else {
        launch("taskmgr.exe");
    }
}

#[derive(PartialEq, Debug)]
pub enum Ended {
    Done, // or it was gone already
    Denied,
    Needed, // Windows itself stops without it
}

/// Ends a program, if it is still the one that was started at `born`: numbers are used again.
pub fn end_exactly(pid: u32, born: i64) -> Ended {
    unsafe {
        let p = match OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(p) => p,
            Err(e) => return if e.code() == ERROR_ACCESS_DENIED.to_hresult() { Ended::Denied } else { Ended::Done },
        };
        let (mut t, mut a, mut b, mut c) = Default::default();
        let mut needed = BOOL::default();
        let same = GetProcessTimes(p, &mut t, &mut a, &mut b, &mut c).is_ok() && ((t.dwHighDateTime as i64) << 32 | t.dwLowDateTime as i64) == born;
        let end = if !same { Ended::Done } else if IsProcessCritical(p, &mut needed).is_err() || needed.as_bool() { Ended::Needed }
            else if TerminateProcess(p, 1).is_ok() { Ended::Done } else { Ended::Denied };
        _ = CloseHandle(p);
        end
    }
}

/// Ends a program at once, without asking it.
pub fn end(pid: u32) -> Result<()> {
    unsafe {
        let p = OpenProcess(PROCESS_TERMINATE, false, pid)?;
        let done = TerminateProcess(p, 1);
        _ = CloseHandle(p);
        done
    }
}

/// The bottom `strip` rows of the wallpaper, exactly as the desktop shows them.
/// ponytail: "Fill" and "Stretch" are exact; Fit, Center and Tile are treated as Fill.
pub fn wallpaper(area: RECT, shrink: i32, strip: i32) -> Image {
    let (sw, sh) = ((area.right - area.left) / shrink, (area.bottom - area.top) / shrink);
    unsafe {
        let load = || -> Result<Image> {
            let desk: IDesktopWallpaper = CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL)?;
            // every screen can have its own; the list also holds screens that are not connected any more
            let mut monitor = desk.GetMonitorDevicePathAt(0)?;
            for i in 1..desk.GetMonitorDevicePathCount()? {
                if desk.GetMonitorRECT(monitor).is_ok_and(|r| r == area) {
                    break;
                }
                CoTaskMemFree(Some(monitor.0 as _));
                monitor = desk.GetMonitorDevicePathAt(i)?;
            }
            let path = HSTRING::from(take(desk.GetWallpaper(monitor)?));
            CoTaskMemFree(Some(monitor.0 as _));
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let frame = wic.CreateDecoderFromFilename(&path, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)?.GetFrame(0)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h)?;
            let (kx, ky) = (sw as f64 / w as f64, sh as f64 / h as f64);
            let k = kx.max(ky);
            let (kx, ky) = if desk.GetPosition()? == DWPOS_STRETCH { (kx, ky) } else { (k, k) };
            let (w, h) = (((w as f64 * kx).round() as i32).max(sw), ((h as f64 * ky).round() as i32).max(sh));
            let conv = wic.CreateFormatConverter()?;
            conv.Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let scaler = wic.CreateBitmapScaler()?;
            scaler.Initialize(&conv, w as u32, h as u32, WICBitmapInterpolationModeFant)?;
            let mut img = Image::new(sw, strip);
            let rc = WICRect { X: (w - sw) / 2, Y: (h - sh) / 2 + sh - strip, Width: sw, Height: strip };
            let bytes = std::slice::from_raw_parts_mut(img.px.as_mut_ptr() as *mut u8, img.px.len() * 4);
            scaler.CopyPixels(&rc, sw as u32 * 4, bytes)?;
            img.px.iter_mut().for_each(|p| *p |= 0xFF000000);
            Ok(img)
        };
        load().unwrap_or_else(|_| {
            let c = GetSysColor(COLOR_BACKGROUND).to_le_bytes();
            Image { w: sw, h: strip, px: vec![u32::from_le_bytes([c[2], c[1], c[0], 255]); (sw * strip) as usize] }
        })
    }
}

/// Changes whenever the wallpaper does, slideshows included.
pub fn wallpaper_stamp() -> Option<std::time::SystemTime> {
    let base = std::env::var("APPDATA").ok()?;
    std::fs::metadata(Path::new(&base).join(r"Microsoft\Windows\Themes\TranscodedWallpaper")).ok()?.modified().ok()
}

/// What the right-hand pill shows. Glyphs are from the Segoe Fluent Icons font.
#[derive(Clone, PartialEq, Default, Debug)]
pub struct Status {
    pub net: char,
    pub volume: char,
    pub battery: Option<(char, u8)>,
    pub time: String,
    pub date: String,
}

fn network() -> char {
    let online = |l: Result<NetworkConnectivityLevel>| l.is_ok_and(|l| l != NetworkConnectivityLevel::None);
    let read = || -> Result<char> {
        // a VPN can be the "internet profile", so look for a connected Wi-Fi card first
        for p in NetworkInformation::GetConnectionProfiles()? {
            if p.IsWlanConnectionProfile()? && online(p.GetNetworkConnectivityLevel()) {
                return Ok(match p.GetSignalBars().and_then(|b| b.Value()).unwrap_or(4) {
                    0 | 1 => '\u{E872}',
                    2 => '\u{E873}',
                    3 => '\u{E874}',
                    _ => '\u{E701}',
                });
            }
        }
        let wired = online(NetworkInformation::GetInternetConnectionProfile()?.GetNetworkConnectivityLevel());
        Ok(if wired { '\u{E839}' } else { '\u{F384}' })
    };
    read().unwrap_or('\u{F384}')
}

static NET: AtomicU32 = AtomicU32::new(0xE701);

/// Asking Windows about the network takes about 90 ms, so it never happens on the thread that draws.
pub fn watch_network() {
    let update = || NET.store(network() as u32, Relaxed);
    std::thread::spawn(move || {
        _ = NetworkInformation::NetworkStatusChanged(&NetworkStatusChangedEventHandler::new(move |_| {
            update();
            Ok(())
        }));
        loop {
            update(); // signal strength has no event
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}

thread_local!(static SPEAKERS: RefCell<Option<(Instant, IAudioEndpointVolume)>> = const { RefCell::new(None) });

pub fn forget_speakers() {
    SPEAKERS.set(None);
}

fn speakers() -> Result<IAudioEndpointVolume> {
    // Finding the speakers is slow, reading their level is not. Look for a changed default device now and then.
    if let Some((at, v)) = SPEAKERS.with_borrow(|s| s.clone()) && at.elapsed().as_secs() < 5 {
        return Ok(v);
    }
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let v: IAudioEndpointVolume = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?.Activate(CLSCTX_ALL, None)?;
        SPEAKERS.set(Some((Instant::now(), v.clone())));
        Ok(v)
    }
}

/// Loudness from 0 to 1, and whether it is muted.
pub fn loudness() -> Option<(f32, bool)> {
    unsafe {
        let v = speakers().ok()?;
        Some((v.GetMasterVolumeLevelScalar().ok()?, v.GetMute().ok()?.as_bool()))
    }
}

pub fn set_loudness(level: f32, mute: bool) {
    if let Ok(v) = speakers() {
        unsafe {
            _ = v.SetMasterVolumeLevelScalar(level, std::ptr::null());
            _ = v.SetMute(mute, std::ptr::null());
        }
    }
}

pub fn volume() -> char {
    match loudness() {
        None | Some((_, true)) => '\u{E74F}',
        Some((l, _)) if l <= 0.0 => '\u{E992}',
        Some((l, _)) if l < 0.34 => '\u{E993}',
        Some((l, _)) if l < 0.67 => '\u{E994}',
        _ => '\u{E995}',
    }
}

/// Talks to the built-in screen's backlight: policy, brightness on power, brightness on battery.
fn backlight(code: u32, data: &mut [u8; 3], set: bool) -> Result<()> {
    unsafe {
        let h = CreateFileW(w!(r"\\.\LCD"), GENERIC_READ.0 | if set { GENERIC_WRITE.0 } else { 0 }, FILE_SHARE_READ | FILE_SHARE_WRITE,
            None, OPEN_EXISTING, Default::default(), None)?;
        let p = data.as_mut_ptr();
        let done = if set { DeviceIoControl(h, code, Some(p as _), 3, None, 0, Some(&mut 0), None) }
            else { DeviceIoControl(h, code, None, 0, Some(p as _), 3, Some(&mut 0), None) };
        _ = CloseHandle(h);
        done
    }
}

fn on_battery() -> bool {
    let mut p = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut p).is_ok() && p.ACLineStatus == 0 }
}

/// What the battery is doing, in words.
pub fn battery_text() -> String {
    let mut p = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut p) }.is_err() || p.BatteryFlag & 128 != 0 {
        return "No battery".into();
    }
    match (p.ACLineStatus, p.BatteryFlag & 8 != 0, p.BatteryLifeTime) {
        (1, true, _) => "Charging".into(),
        (1, false, _) => "Plugged in, not charging".into(),
        (_, _, u32::MAX) => "On battery".into(),
        (_, _, s) => format!("About {} h {} min left", s / 3600, s / 60 % 60),
    }
}

/// Windows power modes: best efficiency, balanced, best performance.
const POWER_MODES: [windows::core::GUID; 3] = [
    windows::core::GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a),
    windows::core::GUID::zeroed(),
    windows::core::GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238),
];

/// These two calls are in Windows but not in its documentation, so look before using them.
fn power_call(name: windows::core::PCSTR) -> Option<unsafe extern "system" fn() -> isize> {
    unsafe { GetProcAddress(LoadLibraryW(w!("powrprof.dll")).ok()?, name) }
}

/// Power modes only do something on the Balanced plan. On any other Windows takes them and ignores them.
const BALANCED: windows::core::GUID = windows::core::GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
const HIGH: windows::core::GUID = windows::core::GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);

/// 0 to 2, or None on a plan that is neither, such as one from the laptop maker.
pub fn power_mode() -> Option<usize> {
    unsafe {
        let mut plan = std::ptr::null_mut();
        PowerGetActiveScheme(None, &mut plan).ok().ok()?;
        let now = *plan;
        LocalFree(Some(HLOCAL(plan as _)));
        if now == HIGH {
            return Some(2);
        }
        let call: unsafe extern "system" fn(*mut windows::core::GUID) -> u32 = std::mem::transmute(power_call(windows::core::s!("PowerGetEffectiveOverlayScheme"))?);
        let mut mode = windows::core::GUID::zeroed();
        (now == BALANCED && call(&mut mode) == 0).then(|| POWER_MODES.iter().position(|m| *m == mode)).flatten()
    }
}

pub fn set_power_mode(i: usize) {
    unsafe {
        if i == 2 && PowerSetActiveScheme(None, Some(&HIGH)).is_ok() {
            return;
        }
        _ = PowerSetActiveScheme(None, Some(&BALANCED));
        if let Some(call) = power_call(windows::core::s!("PowerSetActiveOverlayScheme")) {
            let call: unsafe extern "system" fn(windows::core::GUID) -> u32 = std::mem::transmute(call);
            _ = call(POWER_MODES[i]);
        }
    }
}

/// Screen brightness from 0 to 1. None without a built-in screen.
pub fn brightness() -> Option<f32> {
    let mut b = [0u8; 3];
    backlight(IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS, &mut b, false).ok()?;
    Some(b[if on_battery() { 2 } else { 1 }] as f32 / 100.0)
}

pub fn set_brightness(level: f32) {
    let v = (level * 100.0).round().clamp(0.0, 100.0) as u8;
    _ = backlight(IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS, &mut [3, v, v], true);
}

pub fn battery_glyph(percent: u8, plugged: bool) -> char {
    let step = percent.min(100) as u32 / 10;
    let code = match (plugged, step) {
        (false, 10) => 0xE83F,
        (false, s) => 0xE850 + s,
        (true, 10) => 0xEA93,
        (true, 9) => 0xE83E,
        (true, s) => 0xE85A + s,
    };
    char::from_u32(code).unwrap()
}

pub fn status() -> Status {
    unsafe {
        let mut p = SYSTEM_POWER_STATUS::default();
        let has = GetSystemPowerStatus(&mut p).is_ok() && p.BatteryFlag & 128 == 0 && p.BatteryLifePercent <= 100;
        let (mut t, mut d) = ([0u16; 64], [0u16; 64]);
        let n = GetTimeFormatEx(None, TIME_NOSECONDS, None, None, Some(&mut t));
        let m = GetDateFormatEx(None, Default::default(), None, w!("ddd d MMM"), Some(&mut d), None);
        let s = |b: &[u16], n: i32| String::from_utf16_lossy(&b[..(n - 1).max(0) as usize]);
        Status {
            net: char::from_u32(NET.load(Relaxed)).unwrap_or('\u{F384}'),
            volume: volume(),
            battery: has.then(|| (battery_glyph(p.BatteryLifePercent, p.ACLineStatus == 1), p.BatteryLifePercent)),
            time: s(&t, n),
            date: s(&d, m),
        }
    }
}

/// Lets only DLLs that Microsoft signed or certified load into the bar. Game overlays such as RivaTuner otherwise
/// put themselves into every app with a window, which cost us 54 MB.
pub fn refuse_overlays() {
    let signed = 1u32; // MicrosoftSignedOnly; the certified graphics driver still passes, MitigationOptIn (4) lets RivaTuner in
    unsafe {
        // without this Windows shows a "Bad Image" box for every refused DLL and waits for a click
        SetErrorMode(SEM_FAILCRITICALERRORS);
        _ = SetProcessMitigationPolicy(ProcessSignaturePolicy, &signed as *const _ as _, 4);
    }
}

/// One of the screens. The main one starts at 0, 0; others can lie anywhere around it, and each has its own scale.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Monitor {
    pub name: String,
    pub area: RECT,
    pub work: RECT, // without taskbars
    pub scale: f32,
    pub main: bool,
}

impl Monitor {
    pub fn size(&self) -> (i32, i32) {
        (self.area.right - self.area.left, self.area.bottom - self.area.top)
    }
}

/// The screen a second bar stands on, see `bar` in main.rs. Not set for the first one, which is always on the main screen.
pub static SIDE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn monitor(m: HMONITOR) -> Option<Monitor> {
    let mut i = MONITORINFOEXW::default();
    i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    let (mut x, mut y) = (96, 96);
    unsafe {
        GetMonitorInfoW(m, &mut i as *mut _ as _).ok().ok()?;
        _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
    }
    let name = String::from_utf16_lossy(&i.szDevice).trim_end_matches('\0').to_string();
    Some(Monitor { name, area: i.monitorInfo.rcMonitor, work: i.monitorInfo.rcWork, scale: x as f32 / 96.0, main: i.monitorInfo.dwFlags & 1 != 0 })
}

pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, l: LPARAM) -> BOOL {
        unsafe { (*(l.0 as *mut Vec<Monitor>)).extend(monitor(m)) };
        true.into()
    }
    let mut v: Vec<Monitor> = vec![];
    unsafe { _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize)) };
    v
}

/// The screen our bar stands on.
pub fn ours() -> Monitor {
    if let Some(m) = SIDE.get().and_then(|s| monitors().into_iter().find(|m| m.name == *s)) {
        return m;
    }
    monitor(unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) }).unwrap_or_default()
}

/// The screen at a place, or the nearest one.
pub fn monitor_at((x, y): (i32, i32)) -> Monitor {
    monitor(unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) }).unwrap_or_default()
}

/// The screen most of a window is on, or was on before it was minimized.
pub fn monitor_of(h: HWND) -> Monitor {
    monitor(unsafe { MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST) }).unwrap_or_default()
}

/// The screen the mouse is on.
pub fn monitor_here() -> Monitor {
    let mut p = POINT::default();
    unsafe { _ = GetCursorPos(&mut p) };
    monitor_at((p.x, p.y))
}

static COVER: AtomicIsize = AtomicIsize::new(0); // the last window that was fullscreen

/// True while this window fills our whole screen.
fn covers(h: HWND) -> bool {
    let mut r = RECT::default();
    let shown = unsafe { IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() && GetWindowRect(h, &mut r).is_ok() };
    let a = ours().area;
    // with nothing kept free at the bottom, a maximized window is just as large; but it still has its frame
    let frame = unsafe { IsZoomed(h).as_bool() && GetWindowLongW(h, GWL_STYLE) as u32 & (WS_CAPTION | WS_THICKFRAME).0 != 0 };
    shown && !frame && r.left <= a.left && r.top <= a.top && r.right >= a.right && r.bottom >= a.bottom
}

/// What can be told about a window that is on our screen.
#[derive(Clone, Copy, Default)]
struct Seen {
    desktop: bool,
    airy: bool, // an overlay, a tooltip, one of our own pills: never what the user is in
    covers: bool,
    over: bool, // always on top, or belongs to another window
    titled: bool,
    front: bool, // has the focus
    share: f32, // of the screen
}

/// Whether the screen is taken by a fullscreen window, as far as this window can tell. None: ask the next one below.
fn says(w: Seen) -> Option<bool> {
    match w {
        Seen { desktop: true, .. } => Some(false),
        Seen { airy: true, .. } => None,
        Seen { covers: true, .. } => Some(true),
        // a dialog, a small player or a forgotten little window leaves the fullscreen one below in charge
        _ => (!w.over && w.titled && (w.front || w.share > 0.25)).then_some(false),
    }
}

/// True while a game or video covers our whole screen. None during Alt+Tab, when nobody can tell.
/// The focus alone does not say it: that may be on another screen, on a small window above the game, or nowhere.
pub fn fullscreen() -> Option<bool> {
    struct Look { area: RECT, name: String, front: HWND, found: Option<bool> }
    fn class_of(h: HWND) -> String {
        let mut class = [0u16; 64];
        let n = unsafe { GetClassNameW(h, &mut class) } as usize;
        String::from_utf16_lossy(&class[..n])
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let look = &mut *(l.0 as *mut Look);
            let mut cloaked = 0u32;
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                return true.into();
            }
            _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
            let class = class_of(h);
            let (desktop, covers) = (matches!(class.as_str(), "WorkerW" | "Progman"), covers(h));
            if cloaked != 0 || !(desktop || covers || monitor_of(h).name == look.name) {
                return true.into();
            }
            let (mut r, a) = (RECT::default(), look.area);
            _ = GetWindowRect(h, &mut r);
            let part = (r.right.min(a.right) - r.left.max(a.left)).max(0) as f32 * (r.bottom.min(a.bottom) - r.top.max(a.top)).max(0) as f32;
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            look.found = says(Seen {
                desktop, covers,
                airy: ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT).0 != 0 || class == "Windows.UI.Core.CoreWindow", // Start and search of Windows
                over: ex & WS_EX_TOPMOST.0 != 0 || GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid()),
                titled: GetWindowTextLengthW(h) > 0,
                front: h == look.front,
                share: part / ((a.right - a.left) as f32 * (a.bottom - a.top) as f32).max(1.0),
            });
            look.found.is_none().into()
        }
    }
    let (h, our) = (unsafe { GetForegroundWindow() }, ours());
    if !h.is_invalid() {
        let class = class_of(h);
        if class == "XamlExplorerHostIslandWindow" {
            return None; // Alt+Tab
        }
        if !matches!(class.as_str(), "WorkerW" | "Progman" | "Windows.UI.Core.CoreWindow") && covers(h) {
            COVER.store(h.0 as isize, Relaxed);
            return Some(true);
        }
    }
    let mut look = Look { area: our.area, name: our.name, front: h, found: None };
    unsafe { _ = EnumWindows(Some(each), LPARAM(&mut look as *mut _ as isize)) }; // from the top one down
    Some(look.found.unwrap_or(false))
}

/// Some programs work out the place of their notifications for the main screen, and Windows then takes it for one with a larger
/// scale: almost all of it ends up beside every screen. Such a window is put where it was meant to be.
pub fn stray(h: HWND) {
    let ex = unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32;
    let all = monitors();
    if ex & WS_EX_TOPMOST.0 == 0 || all.iter().all(|m| m.scale == all[0].scale) {
        return;
    }
    let id = h.0 as isize;
    std::thread::spawn(move || {
        let h = HWND(id as _);
        for wait in [350, 900] { // it may slide in
            std::thread::sleep(Duration::from_millis(wait));
            let mut r = RECT::default();
            if unsafe { !IsWindowVisible(h).as_bool() || GetWindowRect(h, &mut r).is_err() } {
                return;
            }
            if let Some((x, y)) = meant(r, &all) {
                unsafe { _ = SetWindowPos(h, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
                return note(&format!("brought back a window of {}", app_of(h).exe.rsplit('\\').next().unwrap_or_default()));
            }
        }
    });
}

/// Where a window that hardly shows would be if its place were not blown up by the scale of another screen.
fn meant(r: RECT, all: &[Monitor]) -> Option<(i32, i32)> {
    let main = all.iter().find(|m| m.main)?;
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let part = |a: RECT| (r.right.min(a.right) - r.left.max(a.left)).max(0) as i64 * (r.bottom.min(a.bottom) - r.top.max(a.top)).max(0) as i64;
    if w < 100 || h < 40 || all.iter().map(|m| part(m.area)).sum::<i64>() * 5 > w as i64 * h as i64 * 2 {
        return None;
    }
    let a = main.area;
    all.iter().filter(|m| m.scale != main.scale).find_map(|m| {
        let k = main.scale / m.scale;
        let [x, y, to_x, to_y] = [r.left, r.top, r.right, r.bottom].map(|v| (v as f32 * k).round() as i32);
        (x >= a.left && y >= a.top && to_x <= a.right && to_y <= a.bottom).then_some((x, y))
    })
}

/// For what can only be understood on this computer. Names programs, never what is in their windows.
pub fn note(text: &str) {
    use std::io::Write;
    let path = std::env::current_exe().unwrap_or_default().with_extension("log");
    let small = std::fs::metadata(&path).is_ok_and(|m| m.len() < 50_000);
    let file = std::fs::OpenOptions::new().create(true).write(true).append(small).truncate(!small).open(path);
    _ = file.map(|mut f| writeln!(f, "{text}"));
}

/// The last fullscreen window, if it still fills the screen.
pub fn cover() -> Option<HWND> {
    Some(HWND(COVER.load(Relaxed) as _)).filter(|h| !h.is_invalid() && covers(*h))
}

/// Call after sending the user to window `to`. Some fullscreen windows stay on top of everything or take the focus
/// right back, and then the other app would be stuck behind them: those get minimized.
fn leave_fullscreen(to: HWND) {
    let Some(h) = cover().filter(|h| *h != to && monitor_of(*h).name == monitor_of(to).name) else { return };
    let (h, to) = (h.0 as isize, to.0 as isize);
    std::thread::spawn(move || unsafe {
        let (h, to) = (HWND(h as _), HWND(to as _));
        let mut how = "went by itself";
        for _ in 0..24 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if !covers(h) {
                break;
            }
            // whatever the reason: what counts is which of the two can be seen where the other window should be
            let mut r = RECT::default();
            let hidden = !IsIconic(to).as_bool() && GetWindowRect(to, &mut r).is_ok()
                && GetAncestor(WindowFromPoint(POINT { x: (r.left + r.right) / 2, y: (r.top + r.bottom) / 2 }), GA_ROOT) == h;
            let on_top = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
            if on_top || hidden || GetForegroundWindow() == h {
                how = "had to be minimized";
                _ = ShowWindowAsync(h, SW_MINIMIZE);
                std::thread::sleep(std::time::Duration::from_millis(100));
                come_forward(to);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let name = |h: HWND| app_of(h).exe.rsplit('\\').next().unwrap_or_default().to_string();
        let end = if GetForegroundWindow() == to { "worked".into() } else { format!("failed, {} is in front", name(GetForegroundWindow())) };
        note(&format!("from fullscreen {} to {}: it {how}, {end}", name(h), name(to)));
    });
}

/// Brings a window of another app to the front, also from behind a fullscreen one.
pub fn focus(h: HWND) {
    if let Some(at) = DROP_AT.lock().unwrap().take() {
        let full = unsafe { IsZoomed(h) }.as_bool();
        place(h, at);
        if full || matches!(at, Spot::Zone(..)) {
            // older .NET apps go back to where they were by themselves right after being maximized,
            // and only a normal window tells how wide its invisible frame is
            let h = h.0 as isize;
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(150));
                place(HWND(h as _), at);
            });
        }
    }
    unsafe {
        if IsIconic(h).as_bool() {
            _ = ShowWindowAsync(h, SW_RESTORE);
        }
    }
    come_forward(h);
    leave_fullscreen(h);
}

/// Where on the screen the next app that is launched or brought forward should appear.
static DROP_AT: Mutex<Option<Spot>> = Mutex::new(None);

pub fn drop_at(at: Spot) {
    *DROP_AT.lock().unwrap() = Some(at);
}

/// The place for a window of this size around a point, inside the free part of the screen.
fn around(at: (i32, i32), size: (i32, i32), work: RECT) -> RECT {
    let fit = |at: i32, size: i32, from: i32, to: i32| (at - size / 2).min(to - size).max(from);
    let (x, y) = (fit(at.0, size.0, work.left, work.right), fit(at.1, size.1, work.top, work.bottom));
    RECT { left: x, top: y, right: x + size.0, bottom: y + size.1 }
}

/// Where a dropped window goes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Spot {
    At((i32, i32)),   // around this point
    Zone(RECT, bool), // fills this part of the screen. True: maximized
}

/// Windows only snap while Shift is down. Asked directly, because the dock never has the keyboard.
pub fn shift() -> bool {
    unsafe { GetAsyncKeyState(VK_SHIFT.0 as i32) < 0 }
}

pub fn spot(at: (i32, i32)) -> Spot {
    let m = monitor_at(at);
    snap(at, m.work, m.scale)
}

/// Every place on the screen snaps to something, so nobody has to drag into the very corner: around the corners a quarter,
/// between them a half, and everything in the middle or right at the top.
fn snap((x, y): (i32, i32), w: RECT, scale: f32) -> Spot {
    // -1, 0 or 1. The corners reach far in, they are wanted most
    let part = |v: i32, from: i32, to: i32, reach: f32| {
        let k = (v - from) as f32 / (to - from) as f32;
        if k < reach { -1 } else if k > 1.0 - reach { 1 } else { 0 }
    };
    let (col, row) = (part(x, w.left, w.right, 0.37), part(y, w.top, w.bottom, 0.39));
    if col == 0 && (row == 0 || y - w.top < (14.0 * scale) as i32) {
        return Spot::Zone(w, true);
    }
    let (mx, my) = ((w.left + w.right) / 2, (w.top + w.bottom) / 2);
    let mut zone = w;
    if col < 0 { zone.right = mx }
    if col > 0 { zone.left = mx }
    if row < 0 { zone.bottom = my }
    if row > 0 { zone.top = my }
    Spot::Zone(zone, false)
}

/// The rectangle for a window of this size, and whether it should be maximized.
fn goal(h: HWND, spot: Spot, size: (i32, i32)) -> (RECT, bool) {
    let style = unsafe { GetWindowLongW(h, GWL_STYLE) } as u32;
    match spot {
        Spot::At(at) => (around(at, size, monitor_at(at).work), false),
        Spot::Zone(r, full) if style & WS_THICKFRAME.0 != 0 => {
            // most windows have an invisible frame; what can be seen should fill the zone
            let (mut all, mut seen) = (RECT::default(), RECT::default());
            let known = unsafe {
                !IsIconic(h).as_bool() && !IsZoomed(h).as_bool() && GetWindowRect(h, &mut all).is_ok()
                    && DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut seen as *mut _ as _, size_of::<RECT>() as u32).is_ok()
            };
            let edge = |v: i32| if known { v.clamp(0, 40) } else { 0 };
            (RECT { left: r.left - edge(seen.left - all.left), top: r.top - edge(seen.top - all.top),
                right: r.right + edge(all.right - seen.right), bottom: r.bottom + edge(all.bottom - seen.bottom) }, full && style & WS_MAXIMIZEBOX.0 != 0)
        }
        Spot::Zone(r, _) => { // cannot change its size
            let middle = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
            (around(middle, size, monitor_at(middle).work), false)
        }
    }
}

/// Moves a window there, also when it is maximized or minimized. Leaves games that fill the screen alone.
fn place(h: HWND, spot: Spot) {
    unsafe {
        let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if GetWindowPlacement(h, &mut p).is_err() || (covers(h) && !IsZoomed(h).as_bool()) {
            return;
        }
        let to = monitor_at(match spot { Spot::At(at) => at, Spot::Zone(r, _) => ((r.left + r.right) / 2, (r.top + r.bottom) / 2) });
        let (n, work, moves) = (p.rcNormalPosition, to.work, to.name != monitor_of(h).name);
        let full = (work.right - work.left, work.bottom - work.top);
        let mut size = (n.right - n.left, n.bottom - n.top);
        if GetWindowLongW(h, GWL_STYLE) as u32 & WS_THICKFRAME.0 != 0 && size.0 * 10 > full.0 * 9 && size.1 * 10 > full.1 * 9 {
            size = (full.0 * 7 / 10, full.1 * 7 / 10); // as large as the screen, that could not be put anywhere
        }
        let (mut r, max) = goal(h, spot, size);
        if max && moves {
            r = around(((work.left + work.right) / 2, (work.top + work.bottom) / 2), size, work); // it fills the screen it is on
        }
        if !max || moves {
            _ = OffsetRect(&mut r, to.area.left - work.left, to.area.top - work.top); // this call leaves out a taskbar at the left or top
            (p.rcNormalPosition, p.showCmd, p.flags) = (r, SW_SHOWNORMAL.0 as u32, WPF_ASYNCWINDOWPLACEMENT);
            _ = SetWindowPlacement(h, &p);
        }
        if max {
            _ = ShowWindowAsync(h, SW_SHOWMAXIMIZED); // keeps its normal place for later
        }
    }
}

/// Keeps a new window at its place while the app starts: many put it back once, or show a small picture first.
fn settle(first: HWND, spot: Spot, mut known: Vec<isize>) {
    let exe = app_of(first).exe;
    place(first, spot);
    known.push(first.0 as isize);
    let (from, mut last) = (Instant::now(), first);
    let mut since = Instant::now();
    while from.elapsed().as_secs() < 6 {
        std::thread::sleep(Duration::from_millis(50));
        if let Some(new) = open_windows().into_iter().find(|h| !known.contains(&(h.0 as isize)) && app_of(*h).exe == exe) {
            known.push(new.0 as isize);
            place(new, spot);
            (last, since) = (new, Instant::now());
        } else if since.elapsed().as_millis() < 900 && unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } >= 0 {
            let mut r = RECT::default();
            let ok = unsafe { GetWindowRect(last, &mut r) }.is_ok();
            let (to, max) = goal(last, spot, (r.right - r.left, r.bottom - r.top));
            let far = [r.left - to.left, r.top - to.top, r.right - to.right, r.bottom - to.bottom].iter().any(|d| d.abs() > if matches!(spot, Spot::At(_)) { 30 } else { 2 });
            if ok && if max { !unsafe { IsZoomed(last) }.as_bool() } else { far } {
                place(last, spot);
            }
        }
    }
}

static LAUNCHED: Mutex<Option<Instant>> = Mutex::new(None);

/// True for a while after something was launched. An app that only blinks then wants to come forward but may not.
pub fn just_launched() -> bool {
    LAUNCHED.lock().unwrap().is_some_and(|t| t.elapsed().as_secs() < 8)
}

/// Programs that start the real one from a folder below their own, as Discord and many others do.
fn runs(launcher: &str, exe: &str) -> bool {
    let (launcher, exe) = (Path::new(launcher), Path::new(exe));
    let same = |a: &Path, b: &Path| a.as_os_str().eq_ignore_ascii_case(b.as_os_str());
    same(launcher, exe) || (launcher.file_name().is_some_and(|n| n.eq_ignore_ascii_case("update.exe"))
        && launcher.parent().is_some_and(|dir| exe.ancestors().skip(1).any(|a| same(a, dir))))
}

/// Windows only lets an app come to the front right after a click, and by then the Start panel is closed and the
/// last app has the focus again. So wait for the window of what was launched, and bring it forward ourselves.
fn bring_forward(target: String) {
    let drop = DROP_AT.lock().unwrap().take();
    let now = Instant::now();
    *LAUNCHED.lock().unwrap() = Some(now);
    let shown = || open_windows().into_iter().filter(|h| unsafe { !IsIconic(*h).as_bool() }).map(|h| h.0 as isize).collect::<Vec<_>>();
    let before = shown();
    std::thread::spawn(move || unsafe {
        _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        std::thread::sleep(std::time::Duration::from_millis(100)); // the panel closes first
        let start = GetForegroundWindow();
        let mut looked = false;
        while now.elapsed().as_secs() < 8 && *LAUNCHED.lock().unwrap() == Some(now) {
            let front = GetForegroundWindow();
            let front_id = front.0 as isize;
            if let Some(new) = shown().into_iter().rev().find(|h| !before.contains(h)) {
                let new = HWND(new as _);
                if front != new { focus(new) } else { leave_fullscreen(new) }
                if let Some(at) = drop {
                    settle(new, at, before);
                }
                break;
            }
            if front != start && before.contains(&front_id) {
                // it was open already and came forward, or the user has gone elsewhere
                if let Some(at) = drop.filter(|_| now.elapsed().as_millis() < 900) {
                    place(front, at);
                }
                break;
            }
            if !looked && now.elapsed().as_millis() > 900 {
                looked = true; // no new window: maybe it was open all along
                let exe = shell_item(&target).and_then(|i| i.GetString(&PKEY_Link_TargetParsingPath)).map(|p| take(p)).unwrap_or_default();
                let old = open_windows().into_iter().find(|h| {
                    let app = app_of(*h);
                    app.target().eq_ignore_ascii_case(&target) || (!exe.is_empty() && runs(&exe, &app.exe))
                });
                if let Some(h) = old {
                    if let Some(at) = drop {
                        place(h, at);
                    }
                    if h != front {
                        focus(h);
                    }
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
        // nothing came up, so do not leave the user with the focus on our dock
        if let Some(h) = cover().filter(|_| GetForegroundWindow() == start && start == HWND(KEY_OWNER.load(Relaxed) as _)) {
            come_forward(h);
        }
        CoUninitialize();
    });
}

/// Hides every window, or brings back the ones it hid. Explorer's own way takes a second here and drops quick clicks.
/// ponytail: windows of programs running as administrator stay, Windows does not let us touch those.
pub fn toggle_desktop() {
    static HIDDEN: Mutex<(Vec<isize>, Vec<isize>)> = Mutex::new((vec![], vec![])); // hidden front to back, and those that stayed
    let mut hidden = HIDDEN.lock().unwrap();
    unsafe {
        let open: Vec<HWND> = open_windows().into_iter().filter(|h| !IsIconic(*h).as_bool()).collect();
        // a window that is still on its way down counts as down
        let new = open.iter().any(|h| !hidden.0.contains(&(h.0 as isize)) && !hidden.1.contains(&(h.0 as isize)));
        if new || hidden.0.is_empty() {
            let (down, stay): (Vec<HWND>, Vec<HWND>) = open.into_iter().partition(|h| ShowWindowAsync(*h, SW_SHOWMINNOACTIVE).as_bool());
            let ids = |v: Vec<HWND>| v.into_iter().map(|h| h.0 as isize).collect();
            *hidden = (ids(down), ids(stay));
            _ = SetForegroundWindow(GetShellWindow());
            return;
        }
        let back = std::mem::take(&mut hidden.0);
        std::thread::spawn(move || {
            let alive: Vec<HWND> = back.into_iter().map(|h| HWND(h as _)).filter(|h| IsWindow(Some(*h)).as_bool()).collect();
            for h in alive.iter().rev() {
                _ = ShowWindowAsync(*h, SW_RESTORE);
            }
            std::thread::sleep(std::time::Duration::from_millis(60));
            // each of them came up in its own time, so put them in their old order
            if let Some(first) = alive.first() {
                come_forward(*first);
            }
            for pair in alive.windows(2) {
                _ = SetWindowPos(pair[1], Some(pair[0]), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            }
        });
    }
}

/// The real ones, not the stand-in that tray.rs puts in front of them.
pub fn taskbars() -> Vec<HWND> {
    let mut v = vec![];
    for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut after = None;
        while let Ok(h) = unsafe { FindWindowExW(None, after, class, None) } {
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            if pid != std::process::id() {
                v.push(h);
            }
            after = Some(h);
        }
    }
    v
}

/// Height of the Windows taskbar on our screen, 0 if there is none.
pub fn taskbar_height() -> i32 {
    let (mut r, our) = (RECT::default(), ours().name);
    if let Some(h) = taskbars().into_iter().find(|h| monitor_of(*h).name == our) {
        unsafe { _ = GetWindowRect(h, &mut r) };
    }
    r.bottom - r.top
}

/// Hides or shows the normal taskbar. Not saved to disk, so signing out always undoes it.
pub fn show_taskbar(show: bool) {
    unsafe {
        for h in taskbars() {
            if IsWindowVisible(h).as_bool() != show {
                _ = ShowWindowAsync(h, if show { SW_SHOWNA } else { SW_HIDE });
            }
        }
    }
}

/// Registers `hwnd` as an app bar that keeps `rows` at the bottom of a screen free of maximized windows.
/// Explorer keeps the Windows taskbar's own rows reserved even while that is hidden, so those must not be included.
pub fn reserve(hwnd: HWND, rows: RECT) {
    unsafe {
        let mut bar = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: hwnd, uCallbackMessage: WM_APP, ..Default::default() };
        SHAppBarMessage(ABM_NEW, &mut bar); // does nothing if already registered
        bar.uEdge = ABE_BOTTOM;
        bar.rc = rows;
        SHAppBarMessage(ABM_SETPOS, &mut bar);
    }
}

/// Rows that maximized windows leave free at the bottom while the bar is away, as with a hidden taskbar of Windows. Over the
/// whole screen they would count as fullscreen, and see-through ones such as Claude then keep pieces of what they showed before.
pub const RIM: i32 = 1;

/// Sets where maximized windows end. Windows forgets this by itself, and Explorer sets its own value now and then,
/// so call it again.
pub fn set_bottom(m: &Monitor, bottom: i32) {
    if m.work.bottom == bottom { return }
    let mut r = RECT { bottom, ..m.work };
    unsafe {
        // quietly: told about it, Explorer would put its own value back. So the windows have to be moved from here
        _ = SystemParametersInfoW(SPI_SETWORKAREA, 0, Some(&mut r as *mut _ as _), Default::default());
        for h in open_windows() {
            if IsZoomed(h).as_bool() && !IsIconic(h).as_bool() && monitor_of(h).name == m.name && GetWindowRect(h, &mut r).is_ok() && r.right - r.left >= m.work.right - m.work.left {
                let over = m.work.left - r.left; // it reaches over the edge by its frame
                _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, bottom + over - r.top, SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS);
            }
        }
    }
}

/// Keeps windows off the Windows taskbars again.
pub fn restore_bottom() {
    let mut bar = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, ..Default::default() };
    if unsafe { SHAppBarMessage(ABM_GETSTATE, &mut bar) } as u32 & ABS_AUTOHIDE != 0 { return } // the user has it that way
    for h in taskbars() {
        let (m, mut r) = (monitor_of(h), RECT::default());
        if unsafe { GetWindowRect(h, &mut r) }.is_ok() && r.bottom == m.area.bottom && r.top > m.area.top && m.work.bottom >= m.area.bottom - RIM {
            set_bottom(&m, r.top);
        }
    }
}

pub fn unreserve(hwnd: HWND) {
    let mut bar = APPBARDATA { cbSize: size_of::<APPBARDATA>() as u32, hWnd: hwnd, ..Default::default() };
    unsafe { SHAppBarMessage(ABM_REMOVE, &mut bar) };
}

/// The folder this opens, empty for File Explorer itself. None if it is something else.
fn folder_of(target: &str) -> Option<&str> {
    let t = target.to_lowercase();
    if t.ends_with(&crate::files::WINDOWS_FILES.to_lowercase()) || t.ends_with("\\explorer.exe") || t == "explorer.exe" {
        return Some("");
    }
    (target.contains('\\') && Path::new(target).is_dir()).then_some(target)
}

pub fn launch(target: &str) {
    if target.ends_with(crate::tasks::WINDOWS_TASKS) {
        return tasks(); // from Start or the dock
    }
    bring_forward(target.into());
    // the pinned Explorer is a shortcut, and so are folders on the desktop
    let behind = if target.to_ascii_lowercase().ends_with(".lnk") { let a = app_at(target); if a.id.is_empty() { a.exe } else { a.id } } else { String::new() };
    if let Some(folder) = folder_of(if behind == crate::files::WINDOWS_FILES || Path::new(&behind).is_dir() { &behind } else { target }) && crate::config::Config::load().folders == 1 {
        return files(folder);
    }
    if let Some(id) = crate::pages::answers(target) {
        _ = std::env::current_exe().and_then(|me| std::process::Command::new(me).args(["--settings", id]).spawn());
        return;
    }
    unsafe {
        if !target.starts_with("::") {
            ShellExecuteW(None, None, &HSTRING::from(target), None, None, SW_SHOWNORMAL);
            return;
        }
        // Control Panel tasks have no path, only an item id
        let mut id = std::ptr::null_mut();
        if SHParseDisplayName(&HSTRING::from(target), None, &mut id, 0, None).is_ok() {
            let mut e = SHELLEXECUTEINFOW { cbSize: size_of::<SHELLEXECUTEINFOW>() as u32, fMask: SEE_MASK_INVOKEIDLIST, lpIDList: id as _,
                nShow: SW_SHOWNORMAL.0, ..Default::default() };
            _ = ShellExecuteExW(&mut e);
            CoTaskMemFree(Some(id as _));
        }
    }
}

/// Opens files with a program, as dropping them on its icon does in Explorer.
pub fn open_with(exe: String, files: Vec<String>) {
    bring_forward(exe.clone());
    let list: Vec<String> = files.into_iter().map(|f| if f.ends_with('\\') { f } else { format!("\"{f}\"") }).collect();
    std::thread::spawn(move || unsafe { // or the window they came from waits as well
        _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        ShellExecuteW(None, None, &HSTRING::from(exe), &HSTRING::from(list.join(" ")), None, SW_SHOWNORMAL);
    });
}

pub fn launch_as_admin(target: &str) {
    unsafe { ShellExecuteW(None, w!("runas"), &HSTRING::from(target), None, None, SW_SHOWNORMAL) };
}

/// Puts a window in front, also after a key press that went through the hook below.
/// Windows only allows that for the program that made the last input, and an empty mouse move counts.
pub fn come_forward(hwnd: HWND) {
    unsafe {
        SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32);
        for _ in 0..5 {
            _ = SetForegroundWindow(hwnd);
            if GetForegroundWindow() == hwnd {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(8)); // that input may not have arrived yet
        }
    }
}

const CF_UNICODETEXT: u32 = 13;

/// Text on the clipboard.
pub fn pasted() -> Option<String> {
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT).ok().and_then(|h| {
            let h = HGLOBAL(h.0);
            let p = GlobalLock(h) as *const u16;
            if p.is_null() {
                return None;
            }
            let most = GlobalSize(h) / 2; // another program wrote this, so do not count on the zero at the end
            let t = std::slice::from_raw_parts(p, most.min(4096));
            let t = String::from_utf16_lossy(&t[..t.iter().position(|c| *c == 0).unwrap_or(t.len())]);
            _ = GlobalUnlock(h);
            Some(t)
        });
        _ = CloseClipboard();
        text
    }
}

pub fn copy(text: &str) {
    let t: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, t.len() * 2) else { return };
        let p = GlobalLock(h) as *mut u16;
        if !p.is_null() {
            p.copy_from_nonoverlapping(t.as_ptr(), t.len());
            _ = GlobalUnlock(h);
        }
        let done = OpenClipboard(None).is_ok() && {
            let done = EmptyClipboard().is_ok() && SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h.0))).is_ok();
            _ = CloseClipboard();
            done
        };
        if !done {
            _ = GlobalFree(Some(h)); // Windows did not take it over
        }
    }
}

static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
static KEY_OWNER: AtomicIsize = AtomicIsize::new(0);
static OWN: [AtomicBool; 4] = [const { AtomicBool::new(false) }; 4]; // the Windows key, Ctrl+Shift+Esc, Alt+Tab, Windows key + E
static SWITCHING: AtomicBool = AtomicBool::new(false); // Tab was pressed and Alt is still held
const NO_KEY: VIRTUAL_KEY = VIRTUAL_KEY(0xE8); // means nothing to any program

/// Sends `msg` to `owner` when the Windows key is tapped alone, instead of opening the Windows Start menu, and with 1
/// for Windows key + I, instead of opening the Windows settings. 2 is for Ctrl+Shift+Esc, if Task Manager is ours, and 3 for
/// Windows key + E, if folders open in ours.
/// Has its own thread, so a busy bar never slows typing down. Windows drops the hook when we end, even by crashing.
pub fn watch_keys(owner: HWND, msg: u32, own: [bool; 4]) {
    thread_local!(static E_HELD: Cell<bool> = const { Cell::new(false) });
    thread_local!(static ALONE: Cell<bool> = const { Cell::new(false) });
    thread_local!(static I_HELD: Cell<bool> = const { Cell::new(false) });
    thread_local!(static ESCAPE_HELD: Cell<bool> = const { Cell::new(false) });
    thread_local!(static TAB_HELD: Cell<bool> = const { Cell::new(false) });
    static MESSAGE: AtomicU32 = AtomicU32::new(0);
    unsafe extern "system" fn hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
            // also from programs: that is how the keys of some keyboards and laptops arrive
            if code == HC_ACTION as i32 && wp.0 as u32 == WM_KEYDOWN && matches!(VIRTUAL_KEY(k.vkCode as u16), VK_VOLUME_UP | VK_VOLUME_DOWN | VK_VOLUME_MUTE) {
                _ = PostMessageW(Some(HWND(KEY_OWNER.load(Relaxed) as _)), crate::popup::MESSAGE, WPARAM(crate::popup::KEY), LPARAM(0));
            }
            if code == HC_ACTION as i32 && k.flags.0 & LLKHF_INJECTED.0 == 0 {
                let key = VIRTUAL_KEY(k.vkCode as u16);
                let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
                let held = |k: VIRTUAL_KEY| GetAsyncKeyState(k.0 as i32) < 0;
                if key == VK_ESCAPE && down && OWN[1].load(Relaxed) && held(VK_CONTROL) && held(VK_SHIFT) && !held(VK_MENU) {
                    if !ESCAPE_HELD.replace(true) {
                        _ = PostMessageW(Some(HWND(KEY_OWNER.load(Relaxed) as _)), MESSAGE.load(Relaxed), WPARAM(2), LPARAM(0));
                    }
                    return LRESULT(1);
                }
                if key == VK_ESCAPE && !down && ESCAPE_HELD.replace(false) {
                    return LRESULT(1);
                }
                if switch(key, down, k.flags.contains(LLKHF_ALTDOWN), &TAB_HELD) {
                    ALONE.set(false);
                    return LRESULT(1);
                }
                if key == VK_E && down && OWN[3].load(Relaxed) && (held(VK_LWIN) || held(VK_RWIN)) && ![VK_SHIFT, VK_CONTROL, VK_MENU].into_iter().any(held) {
                    if !E_HELD.replace(true) {
                        press(&[NO_KEY]);
                        _ = PostMessageW(Some(HWND(KEY_OWNER.load(Relaxed) as _)), MESSAGE.load(Relaxed), WPARAM(3), LPARAM(0));
                    }
                    ALONE.set(false);
                    return LRESULT(1);
                }
                if key == VK_E && !down && E_HELD.replace(false) {
                    return LRESULT(1);
                }
                if !OWN[0].load(Relaxed) {
                    return CallNextHookEx(None, code, wp, lp);
                }
                if key == VK_I && down && (held(VK_LWIN) || held(VK_RWIN)) && ![VK_SHIFT, VK_CONTROL, VK_MENU].into_iter().any(held) {
                    if !I_HELD.replace(true) {
                        press(&[NO_KEY]); // or letting go of the Windows key opens Start
                        _ = PostMessageW(Some(HWND(KEY_OWNER.load(Relaxed) as _)), MESSAGE.load(Relaxed), WPARAM(1), LPARAM(0));
                    }
                    ALONE.set(false);
                    return LRESULT(1);
                }
                if key == VK_I && !down && I_HELD.replace(false) {
                    return LRESULT(1);
                }
                if key != VK_LWIN && key != VK_RWIN {
                    ALONE.set(ALONE.get() && !down);
                } else if down {
                    // held keys repeat; only the first press starts a tap
                    ALONE.set(ALONE.get() || GetAsyncKeyState(key.0 as i32) >= 0);
                } else if ALONE.replace(false) {
                    // Windows opens Start unless another key came in between, so slip one in before the release
                    let one = |k, f| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: k, dwFlags: f, ..Default::default() } } };
                    let up = KEYEVENTF_KEYUP;
                    SendInput(&[one(NO_KEY, Default::default()), one(NO_KEY, up), one(key, up | KEYEVENTF_EXTENDEDKEY)], size_of::<INPUT>() as i32);
                    _ = PostMessageW(Some(HWND(KEY_OWNER.load(Relaxed) as _)), MESSAGE.load(Relaxed), WPARAM(0), LPARAM(0));
                    return LRESULT(1);
                }
            }
            CallNextHookEx(None, code, wp, lp)
        }
    }
    KEY_OWNER.store(owner.0 as isize, Relaxed);
    MESSAGE.store(msg, Relaxed);
    OWN.iter().zip(own).for_each(|(o, on)| o.store(on, Relaxed));
    std::thread::spawn(move || unsafe {
        _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL); // keys must not wait for a busy game
        let set = || SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook), None, 0).ok();
        let mut on = if own.contains(&true) { set() } else { None };
        HOOK_THREAD.store(GetCurrentThreadId(), Relaxed);
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            if m.message == WM_APP {
                if let Some(h) = on.take() {
                    _ = UnhookWindowsHookEx(h);
                }
                if m.wParam.0 == 1 {
                    on = set();
                }
            }
        }
    });
}

/// Alt+Tab and the keys that belong to it. True if Windows should not hear of this one.
fn switch(key: VIRTUAL_KEY, down: bool, alt: bool, tab: &'static std::thread::LocalKey<Cell<bool>>) -> bool {
    use crate::cards::*;
    let held = |k: VIRTUAL_KEY| unsafe { GetAsyncKeyState(k.0 as i32) } < 0;
    let send = |what: usize| unsafe { _ = PostMessageW(Some(hwnd()), KEY, WPARAM(what), LPARAM(0)) };
    if key == VK_TAB && !down {
        return tab.replace(false);
    }
    if !down {
        if matches!(key, VK_MENU | VK_LMENU | VK_RMENU) && SWITCHING.swap(false, Relaxed) {
            send(TAKE);
        }
        return false;
    }
    if !alt || !OWN[2].load(Relaxed) || hwnd().is_invalid() {
        return false;
    }
    let what = match key {
        VK_TAB if !held(VK_CONTROL) && !held(VK_LWIN) && !held(VK_RWIN) => if shift() { BACK } else { NEXT },
        _ if !SWITCHING.load(Relaxed) => return false,
        VK_RIGHT => NEXT,
        VK_LEFT => BACK,
        VK_UP => UP,
        VK_DOWN => DOWN,
        VK_ESCAPE => CANCEL,
        _ => return false,
    };
    if key == VK_TAB {
        tab.set(true);
        if !SWITCHING.swap(true, Relaxed) {
            press(&[NO_KEY]); // or the app would take Alt alone for a call to its menu bar
        }
    }
    if what == CANCEL {
        SWITCHING.store(false, Relaxed);
    }
    send(what);
    true
}

/// A window was picked with the mouse, so letting go of Alt means nothing any more.
pub fn done_switching() {
    SWITCHING.store(false, Relaxed);
}

/// Sets the hook anew or takes it away. Windows silently drops a hook that was once too slow, so do this now and then.
pub fn own_keys(own: [bool; 4]) {
    OWN.iter().zip(own).for_each(|(o, on)| o.store(on, Relaxed));
    unsafe { _ = PostThreadMessageW(HOOK_THREAD.load(Relaxed), WM_APP, WPARAM(own.contains(&true) as usize), LPARAM(0)) };
}

/// Presses the keys in order, then lets go in reverse.
pub fn press(keys: &[VIRTUAL_KEY]) {
    let key = |k: &VIRTUAL_KEY, f| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: *k, dwFlags: f, ..Default::default() } },
    };
    let all: Vec<INPUT> = keys.iter().map(|k| key(k, Default::default()))
        .chain(keys.iter().rev().map(|k| key(k, KEYEVENTF_KEYUP))).collect();
    unsafe { SendInput(&all, size_of::<INPUT>() as i32) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_things_above_a_game_leave_it_fullscreen() {
        let app = Seen { titled: true, share: 0.9, ..Default::default() };
        let first = |all: &[Seen]| all.iter().find_map(|w| says(*w)).unwrap_or(false);
        let game = Seen { covers: true, share: 1.0, ..Default::default() }; // without a title, too
        assert!(first(&[game]) && first(&[Seen { airy: true, front: true, ..app }, game]) && first(&[Seen { over: true, front: true, ..app }, game]));
        assert!(first(&[Seen { share: 0.1, ..app }, game]) && !first(&[Seen { share: 0.1, front: true, ..app }, game]));
        assert!(!first(&[app, game]) && !first(&[Seen { desktop: true, covers: true, ..app }, game]) && !first(&[]));
    }

    #[test]
    fn a_notification_beside_the_screen_is_brought_back() {
        let m = |main, scale, l, t, r, b| Monitor { main, scale, area: RECT { left: l, top: t, right: r, bottom: b }, ..Default::default() };
        let all = [m(true, 1.0, 0, 0, 1920, 1080), m(false, 1.5, -445, 1080, 2115, 2680)];
        let at = |l, t, w, h| meant(RECT { left: l, top: t, right: l + w, bottom: t + h }, &all);
        assert_eq!(at(2085, 1208, 780, 397), Some((1390, 805))); // as seen on 28 December 2026
        assert_eq!(at(1500, 1208, 780, 397), None); // three quarters of it can be read
        assert_eq!(at(1520, 660, 390, 400), None);
        assert_eq!(at(-9000, -9000, 780, 397), None); // hidden on purpose
    }

    #[test]
    fn apps_match_by_id_then_exe() {
        let a = |id: &str, exe: &str| AppId { id: id.into(), exe: exe.into() };
        assert!(a("X", "").same(&a("x", "c:\\b.exe")));
        assert!(a("", "C:\\A.exe").same(&a("", "c:\\a.exe")));
        assert!(a("", "C:\\A.exe").same(&a("Some.App", "c:\\a.exe"))); // a plain pin, a window with an id
        assert!(!a("PwaOne", "c:\\brave.exe").same(&a("PwaTwo", "c:\\brave.exe")));
        assert!(!a("", "").same(&a("", "")));
    }

    #[test]
    fn launchers_are_tied_to_their_app() {
        assert!(runs(r"C:\A\app.exe", r"c:\a\App.exe"));
        assert!(runs(r"C:\Users\x\Discord\Update.exe", r"C:\Users\x\Discord\app-1.0\Discord.exe"));
        assert!(!runs(r"C:\Users\x\Discord\Update.exe", r"C:\Users\x\Slack\slack.exe"));
        assert!(!runs(r"C:\A\app.exe", r"C:\A\other.exe"));
    }

    #[test]
    fn battery_glyphs() {
        assert_eq!(battery_glyph(0, false), '\u{E850}');
        assert_eq!(battery_glyph(79, false), '\u{E857}');
        assert_eq!(battery_glyph(100, false), '\u{E83F}');
        assert_eq!(battery_glyph(85, true), '\u{E862}');
        assert_eq!(battery_glyph(100, true), '\u{EA93}');
    }

    #[test]
    fn text_stays_readable_on_its_own_colour() {
        use crate::glass::{DARK, LIGHT};
        let light = |p: u32| {
            let c = |v: u32| { let v = (v & 255) as f32 / 255.0; if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } };
            0.2126 * c(p >> 16) + 0.7152 * c(p >> 8) + 0.0722 * c(p)
        };
        for (s, size) in [(1.0, 13.0), (1.5, 13.0), (1.5, 15.0), (2.0, 12.0)] {
            for (ink, back) in [(LIGHT, 0xFFFFFFFF), (DARK, 0xFF141820)] {
                let m = text("10:08 PM 80%", "Segoe UI Variable Text", size * s, 500);
                let (w, h) = (m.w + 40, m.h + 40);
                let mut img = Image { w, h, px: vec![back; (w * h) as usize] };
                img.readable(&m, 20, 20, ink, ink, s);
                // compare solid strokes with the empty pixels two steps beside them
                let cover = |x: i32, y: i32| if x < 0 || x >= m.w { 0 } else { m.px[(y * m.w + x) as usize] & 255 };
                let mut ratios = vec![];
                for y in 0..m.h {
                    for x in 0..m.w {
                        for d in [-2, 2] {
                            if cover(x, y) > 230 && cover(x + d, y) == 0 {
                                let at = |x: i32| light(img.px[((y + 20) * w + x + 20) as usize]);
                                let (a, b) = (at(x), at(x + d));
                                ratios.push((a.max(b) + 0.05) / (a.min(b) + 0.05));
                            }
                        }
                    }
                }
                ratios.sort_by(f32::total_cmp);
                let (low, mid) = (ratios[ratios.len() / 20], ratios[ratios.len() / 2]);
                println!("scale {s} size {size} ink {ink:?}: contrast {mid:.1}, weakest 5% {low:.1}");
                assert!(low >= 4.5, "contrast {low}");
            }
        }
    }

    /// Not a check, a measurement: `cargo test --release costs -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn costs() {
        use windows::Win32::System::ProcessStatus::*;
        fn mb() -> f32 {
            let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
            unsafe { _ = GetProcessMemoryInfo(GetCurrentProcess(), &mut m as *mut _ as _, size_of_val(&m) as u32) };
            m.PrivateUsage as f32 / 1048576.0
        }
        fn time(name: &str, f: &mut dyn FnMut()) {
            let a = mb();
            let t = std::time::Instant::now();
            f();
            let first = t.elapsed();
            let t = std::time::Instant::now();
            (0..5).for_each(|_| f());
            println!("{name:22} first {first:>10.2?}  then {:>10.2?}  memory +{:.1} MB", t.elapsed() / 5, mb() - a);
        }
        unsafe { _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        println!("start {:.1} MB", mb());
        time("network", &mut || _ = network());
        time("volume", &mut || _ = volume());
        time("whole status", &mut || _ = status());
        time("open windows", &mut || _ = open_windows());
        time("fullscreen", &mut || _ = fullscreen().is_some());
        time("file stamps", &mut || _ = (wallpaper_stamp(), std::fs::metadata(pins_folder())));
        time("show_taskbar", &mut || _ = taskbars());
        time("wallpaper", &mut || _ = wallpaper(ours().area, 1, 260));
        time("pins", &mut || _ = pins());
        time("explorer icon", &mut || _ = icon("shell:AppsFolder\\Microsoft.Windows.Explorer", 70));
        let img = Image::new(1100, 180);
        time("draw glass pill", &mut || _ = crate::glass::pill(1100, 180, crate::glass::Rect { x: 24.0, y: 78.0, w: 1052.0, h: 84.0 }, &img, 1.5, crate::config::Config::default().look()));
    }

    #[test]
    fn snaps_like_windows() {
        let w = RECT { left: 0, top: 0, right: 2560, bottom: 1480 };
        let z = |x, y| match snap((x, y), w, 1.5) {
            Spot::At(_) => None,
            Spot::Zone(r, full) => Some((r.left, r.top, r.right, r.bottom, full)),
        };
        assert_eq!(z(1280, 740), Some((0, 0, 2560, 1480, true)));
        assert_eq!(z(1280, 2), Some((0, 0, 2560, 1480, true)));
        assert_eq!(z(1280, 300), Some((0, 0, 2560, 740, false)));
        assert_eq!(z(1280, 1200), Some((0, 740, 2560, 1480, false)));
        assert_eq!(z(700, 740), Some((0, 0, 1280, 1480, false)));
        assert_eq!(z(1900, 740), Some((1280, 0, 2560, 1480, false)));
        for (x, y, r) in [(3, 3, (0, 0, 1280, 740)), (800, 500, (0, 0, 1280, 740)), (1750, 500, (1280, 0, 2560, 740)), (3, 1590, (0, 740, 1280, 1480)), (2559, 1400, (1280, 740, 2560, 1480))] {
            assert_eq!(z(x, y), Some((r.0, r.1, r.2, r.3, false)), "{x},{y}");
        }
    }

    #[test]
    fn folders_are_told_from_programs() {
        assert_eq!((folder_of(r"shell:AppsFolder\Microsoft.Windows.Explorer"), folder_of(r"C:\Windows\explorer.exe"), folder_of(r"C:\Windows")), (Some(""), Some(""), Some(r"C:\Windows")));
        assert!(folder_of(r"C:\Windows\notepad.exe").is_none() && folder_of("ms-settings:").is_none() && folder_of("src").is_none());
    }

    #[test]
    fn every_screen_is_found_where_it_is() {
        let all = monitors();
        assert!(all.iter().filter(|m| m.main && (m.area.left, m.area.top) == (0, 0)).count() == 1 && ours().main, "{all:?}");
        for m in &all {
            assert_eq!(monitor_at(((m.area.left + m.area.right) / 2, (m.area.top + m.area.bottom) / 2)), *m);
            assert!(m.scale >= 1.0 && m.size().0 >= m.work.right - m.work.left);
            let wall = wallpaper(m.area, 2, 100);
            assert_eq!((wall.w, wall.h), (m.size().0 / 2, 100));
        }
    }

    #[test]
    fn a_dropped_window_stays_on_the_screen() {
        let work = RECT { left: 0, top: 0, right: 2560, bottom: 1480 };
        let r = |a, s| { let r = around(a, s, work); (r.left, r.top, r.right - r.left, r.bottom - r.top) };
        assert_eq!(r((1000, 700), (800, 600)), (600, 400, 800, 600));
        assert_eq!(r((10, 1590), (800, 600)), (0, 880, 800, 600));
        assert_eq!(r((2550, 5), (800, 600)), (1760, 0, 800, 600));
        assert_eq!(r((100, 100), (4000, 3000)), (0, 0, 4000, 3000));
    }
}
