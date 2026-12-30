//! The icons programs put next to the clock.
//!
//! Programs hand these to the first window of class Shell_TrayWnd. We put an invisible one in front of the real
//! taskbar, note down each icon, and pass every message on, so the Windows taskbar stays complete. When we end,
//! even by crashing, our window is gone and programs reach the real one directly again.
use crate::glass::Image;
use crate::win;
use std::sync::Mutex;
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

#[derive(Clone, Default)]
pub struct Icon {
    pub hwnd: isize,
    pub id: u32,
    guid: Option<[u8; 16]>,
    message: u32,
    version: u32,
    hidden: bool,
    pub tip: String,
    pub image: Option<Image>,
}
static ICONS: Mutex<Vec<Icon>> = Mutex::new(vec![]);

/// One Shell_NotifyIcon call. The layout is the 32-bit one, whatever the sender is.
#[derive(Default, Debug)]
struct Note {
    action: u32, // 0 add, 1 change, 2 delete, 3 focus, 4 set version
    hwnd: isize,
    id: u32,
    flags: u32,
    message: u32,
    icon: u32,
    tip: String,
    state: u32,
    state_mask: u32,
    version: u32,
    guid: [u8; 16],
}

impl Note {
    fn parse(b: &[u8]) -> Option<Note> {
        let int = |at: usize| b.get(at..at + 4).map_or(0, |v| u32::from_le_bytes(v.try_into().unwrap()));
        if b.len() < 32 || int(0) != 0x34753423 {
            return None;
        }
        let tip: Vec<u16> = b[32..b.len().min(288)].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect();
        Some(Note {
            action: int(4), hwnd: int(12) as i32 as isize, id: int(16), flags: int(20), message: int(24), icon: int(28),
            tip: String::from_utf16_lossy(&tip), state: int(288), state_mask: int(292), version: int(808),
            guid: b.get(944..960).map_or([0; 16], |g| g.try_into().unwrap()),
        })
    }
}

/// Returns false if the call was about an icon we do not know.
fn apply(icons: &mut Vec<Icon>, n: Note, image: Option<Image>) -> bool {
    let guid = (n.flags & 0x20 != 0).then_some(n.guid);
    let at = icons.iter().position(|i| if guid.is_some() { i.guid == guid } else { i.hwnd == n.hwnd && i.id == n.id });
    let at = match (n.action, at) {
        (2, Some(at)) => {
            icons.remove(at);
            return true;
        }
        (0 | 1, None) => {
            icons.push(Icon { hwnd: n.hwnd, id: n.id, guid, ..Default::default() });
            icons.len() - 1
        }
        (_, Some(at)) => at,
        _ => return false,
    };
    let i = &mut icons[at];
    match n.action {
        0 | 1 => {
            i.hwnd = n.hwnd;
            i.id = n.id;
            if n.flags & 1 != 0 {
                i.message = n.message;
            }
            if image.is_some() {
                i.image = image;
            }
            if n.flags & 4 != 0 {
                i.tip = n.tip.split(['\r', '\n']).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("  ·  ");
            }
            if n.flags & 8 != 0 && n.state_mask & 1 != 0 {
                i.hidden = n.state & 1 != 0;
            }
        }
        4 => i.version = n.version,
        _ => {}
    }
    true
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_COPYDATA => {
                let mut answer = 0;
                if let Some(real) = win::taskbars().first() {
                    SendMessageTimeoutW(*real, msg, wp, lp, SMTO_ABORTIFHUNG, 2000, Some(&mut answer));
                }
                let c = &*(lp.0 as *const COPYDATASTRUCT);
                if c.dwData == 1 && !c.lpData.is_null()
                    && let Some(n) = Note::parse(std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize))
                {
                    // the sender waits for us, so its icon still exists right now
                    let image = (n.flags & 2 != 0 && n.icon != 0).then(|| win::icon_pixels(HICON(n.icon as i32 as isize as _))).flatten();
                    let known = apply(&mut ICONS.lock().unwrap(), n, image);
                    crate::panel::poke();
                    return LRESULT((answer != 0 || known) as isize);
                }
                LRESULT(answer as isize)
            }
            WM_TIMER => {
                // programs look for the first taskbar from the top, so stay in front of the real one
                _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                LRESULT(0)
            }
            WM_COMMAND | WM_USER.. => {
                win::taskbars().first().map(|real| PostMessageW(Some(*real), msg, wp, lp));
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

pub fn start() {
    std::thread::spawn(|| unsafe {
        let inst = GetModuleHandleW(None).unwrap().into();
        let class = w!("Shell_TrayWnd");
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: class, ..Default::default() });
        let Ok(h) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class, None, WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None)
            else { return };
        _ = ChangeWindowMessageFilterEx(h, WM_COPYDATA, MSGFLT_ALLOW, None);
        SetTimer(Some(h), 1, 1000, None);
        wndproc(h, WM_TIMER, WPARAM(0), LPARAM(0));
        // every program that follows the rules now adds its icons again
        _ = SendNotifyMessageW(HWND_BROADCAST, RegisterWindowMessageW(w!("TaskbarCreated")), WPARAM(0), LPARAM(0));
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            DispatchMessageW(&m);
        }
    });
}

/// Icons to show; those of programs that have ended are dropped.
pub fn icons() -> Vec<Icon> {
    let mut all = ICONS.lock().unwrap();
    all.retain(|i| unsafe { IsWindow(Some(HWND(i.hwnd as _))) }.as_bool());
    all.iter().filter(|i| !i.hidden && i.image.is_some() && i.message != 0).cloned().collect()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Button {
    Left,
    Double,
    Right,
}

/// Tells the program its icon was clicked, the same way the Windows taskbar does.
pub fn click(hwnd: isize, id: u32, button: Button) {
    let Some(i) = ICONS.lock().unwrap().iter().find(|i| i.hwnd == hwnd && i.id == id).cloned() else { return };
    unsafe {
        let h = HWND(hwnd as _);
        let (mut pid, mut p) = (0, POINT::default());
        GetWindowThreadProcessId(h, Some(&mut pid));
        _ = AllowSetForegroundWindow(pid); // or its menu would not close again
        _ = GetCursorPos(&mut p);
        let send = |event: u32| {
            let (wp, lp) = if i.version >= 4 {
                ((p.x as u16 as usize) | (p.y as u16 as usize) << 16, (event & 0xFFFF | id << 16) as isize)
            } else {
                (id as usize, event as isize)
            };
            _ = PostMessageW(Some(h), i.message, WPARAM(wp), LPARAM(lp));
        };
        let new = i.version >= 3;
        match button {
            Button::Left => {
                send(WM_LBUTTONDOWN);
                send(WM_LBUTTONUP);
                if new {
                    send(WM_USER); // NIN_SELECT
                }
            }
            Button::Double => send(WM_LBUTTONDBLCLK),
            Button::Right => {
                send(WM_RBUTTONDOWN);
                send(WM_RBUTTONUP);
                if new {
                    send(WM_CONTEXTMENU);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(action: u32, hwnd: u32, id: u32, flags: u32, tip: &str) -> Vec<u8> {
        let mut b = vec![0u8; 964];
        let mut put = |at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        for (at, v) in [(0, 0x34753423), (4, action), (12, hwnd), (16, id), (20, flags), (24, 0x8001), (808, 4)] {
            put(at, v);
        }
        for (i, c) in tip.encode_utf16().enumerate() {
            b[32 + i * 2..34 + i * 2].copy_from_slice(&c.to_le_bytes());
        }
        b
    }

    #[test]
    fn follows_an_icon_from_add_to_delete() {
        let mut v = vec![];
        let go = |b: Vec<u8>, v: &mut Vec<Icon>| apply(v, Note::parse(&b).unwrap(), None);
        assert!(go(call(0, 7, 1, 1 | 4, "Steam\nonline"), &mut v));
        assert!(go(call(4, 7, 1, 0, ""), &mut v));
        assert!(go(call(1, 7, 1, 4, "Steam"), &mut v)); // a change without a message keeps the old one
        assert_eq!((v.len(), v[0].message, v[0].version, v[0].tip.as_str()), (1, 0x8001, 4, "Steam"));
        assert!(!go(call(2, 7, 2, 0, ""), &mut v));
        assert!(go(call(2, 7, 1, 0, ""), &mut v));
        assert!(v.is_empty());
        assert!(Note::parse(&[0; 964]).is_none());
        assert!(Note::parse(&call(0, 7, 1, 4, "x")[..40]).is_some()); // short messages must not crash us
    }
}
