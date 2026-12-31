//! Quality mode: live glass over the windows behind it.
//!
//! Runs on its own thread with extra click-through windows, one right below each pill and one below an open panel.
//! While an app window is behind a pill, that window (and only that) is captured, blurred and bent on the graphics card. When nothing
//! is behind, the captures stop and the bar goes back to its cached wallpaper glass; a while later the graphics
//! part is unloaded as well.
use crate::glass::{self, Form, Image, Look, Rect};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::{Fxc::*, *};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::{Common::*, *};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Error, Interface, PCSTR, Result, factory, s, w};

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
const UNLOAD: u64 = 20; // seconds with nothing behind the glass
const AWAY: u64 = 300; // the same while the bar has slid away: loading takes 0.2 s, which would be felt every time it comes up
const MIP: u32 = 4; // brightness is read from a 1/16 size copy

pub const FAST: i64 = 330_000; // least time between two pictures of a window, in ten millionths of a second
pub const EASY: i64 = 1_000_000; // while only the handle shows, or another window is in use: that one may be a game
const REACH: i32 = 48; // glass shows a little of what lies beside it

/// One piece of glass: its canvas on the screen, the glass inside that canvas, and the wallpaper behind it.
#[derive(PartialEq)]
pub struct Pill {
    pub owner: isize,
    pub x: i32,
    pub y: i32,
    pub rect: Rect,
    pub radius: f32,
    pub back: Image,
    pub scale: f32,
    pub look: Look,
    pub sigma: f32, // blur in pixels
    pub shade: f32, // how much of a colour is mixed in
    pub tone: Option<[f32; 3]>, // that colour, or None for the one opposite to the text
    pub dark: bool, // starts with dark text
    pub from: Option<Form>, // what it grows out of, see `grow`
    pub stays: bool, // that one is to be seen also while the bar is away
}

pub const CAP: f32 = 0.36; // see lens.hlsl: as bright as a window may get behind white text

/// Same softness as the three box blurs of `radius` in glass.rs.
pub fn sigma(radius: f32) -> f32 {
    (radius * (radius + 1.0)).sqrt()
}

/// Dock, status pill, the small handle that shows while those are away, open panel, pop-up.
const N: usize = 5;
pub const STATUS: usize = 1;
pub const OVAL: usize = 2;
pub const PANEL: usize = 3;
pub const POPUP: usize = 4;
type Pills = [Option<Arc<Pill>>; N];

struct Shared {
    pills: Pills,
    hidden: bool,
    version: u32,
    running: bool,
    ticket: [u32; N], // of the panel and the pop-up that are open now
}
static SHARED: Mutex<Shared> = Mutex::new(Shared { pills: [const { None }; N], hidden: false, version: 0, running: false, ticket: [0; N] });
/// Smaller pieces of glass inside the panel, in pixels of its canvas: x, y, w, h, radius, first and last visible row, strength 0 to 1.
pub type Piece = [f32; 8];
pub const PIECES: usize = 64;
static INSIDE: Mutex<(u32, Vec<Piece>)> = Mutex::new((0, vec![]));

pub fn show_pieces(new: Vec<Piece>) {
    let mut p = INSIDE.lock().unwrap();
    if p.1 != new {
        *p = (p.0.wrapping_add(1), new);
        ring();
    }
}

static GROWN: AtomicU32 = AtomicU32::new(1f32.to_bits()); // how far dock and status pill have come out of what they grow from

/// 0: they are what they grow out of. 1: they are themselves.
pub fn grow(t: f32) {
    if GROWN.swap(t.to_bits(), Relaxed) != t.to_bits() { ring() }
}

fn grown() -> f32 {
    f32::from_bits(GROWN.load(Relaxed))
}

static SEEN: [AtomicU32; N] = [AtomicU32::new(0), AtomicU32::new(255), AtomicU32::new(0), AtomicU32::new(0), AtomicU32::new(0)]; // how much of the status pill, the handle and the pop-up can be seen, 0 to 255

pub fn fade(i: usize, seen: u8) {
    if SEEN[i].swap(seen as u32, Relaxed) != seen as u32 { ring() }
}

fn on_screen(i: usize, p: &Pill, hidden: bool) -> bool {
    if i == OVAL { SEEN[i].load(Relaxed) > 0 } else { i > OVAL || !hidden || p.stays }
}

/// Nothing but the handle and what stays is shown, but everything stays as it was.
pub fn hide(hidden: bool) {
    change(|s| s.hidden = hidden);
}

static HOME: AtomicIsize = AtomicIsize::new(0); // window that hears about changes
static STATE: AtomicU32 = AtomicU32::new(0);

/// Which pieces are live, and on which ones the text should be dark.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct State(u32);

impl State {
    pub fn now() -> State {
        State(STATE.load(Relaxed))
    }
    pub fn live(self, i: usize) -> bool {
        self.0 >> i & 1 == 1
    }
    pub fn dark(self, i: usize) -> bool {
        self.0 >> (i + N) & 1 == 1
    }
}
static DRAGGING: AtomicBool = AtomicBool::new(false);

fn bell() -> HANDLE {
    static BELL: OnceLock<isize> = OnceLock::new();
    HANDLE(*BELL.get_or_init(|| unsafe { CreateEventW(None, false, false, None) }.expect("event").0 as isize) as _)
}
fn ring() {
    unsafe { _ = SetEvent(bell()) };
}

fn change(edit: impl FnOnce(&mut Shared)) {
    let mut s = SHARED.lock().unwrap();
    edit(&mut s);
    s.version += 1;
    if s.pills.iter().any(|p| p.is_some()) && !s.running {
        s.running = true;
        std::thread::spawn(thread);
    }
    ring();
}

/// Starts, updates or (with None) stops the live glass of the pills and the handle. Never waits.
pub fn show(home: HWND, pills: [Option<Pill>; 3], hidden: bool) {
    HOME.store(home.0 as isize, Relaxed);
    change(|s| {
        s.hidden = hidden;
        for (old, new) in s.pills.iter_mut().zip(pills) {
            if old.as_deref() != new.as_ref() { *old = new.map(Arc::new) } // building the same one again could flicker
        }
    });
}

/// Ends the live glass of the panel or the pop-up. The ticket is for the next one, whose wallpaper takes a moment to load.
pub fn next(i: usize) -> u32 {
    let mut ticket = 0;
    change(|s| {
        s.pills[i] = None;
        s.ticket[i] += 1;
        ticket = s.ticket[i];
    });
    ticket
}

/// Does nothing if that one has been closed in the meantime.
pub fn show_late(i: usize, ticket: u32, pill: Pill) {
    change(|s| if s.ticket[i] == ticket { s.pills[i] = Some(Arc::new(pill)) });
}

fn thread() {
    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
    loop {
        wait_until_needed();
        // the graphics driver can restart under us; start over instead of giving up
        let result = Lens::new().and_then(|mut l| l.run());
        let failed = result.is_err();
        if let Err(e) = result {
            let log = std::env::current_exe().unwrap_or_default().with_extension("log");
            _ = std::fs::write(log, format!("live glass: {e}"));
        }
        post(0);
        let mut s = SHARED.lock().unwrap();
        if s.pills.iter().all(|p| p.is_none()) {
            s.running = false;
            return;
        }
        drop(s);
        if failed {
            std::thread::sleep(Duration::from_secs(2));
        }
    }
}

/// Returns once a window is behind a pill, or live glass is switched off. Uses no graphics card.
fn wait_until_needed() {
    loop {
        let (pills, hidden) = { let s = SHARED.lock().unwrap(); (s.pills.clone(), s.hidden) };
        if pills.iter().all(|p| p.is_none()) || pills.iter().enumerate().any(|(i, p)| p.as_ref().is_some_and(|p| on_screen(i, p, hidden) && !p.behind(i, hidden).is_empty())) {
            return;
        }
        unsafe { WaitForSingleObject(bell(), 250) };
    }
}

impl Pill {
    /// The glass on the screen.
    fn area(&self) -> RECT {
        let (x, y) = (self.x + self.rect.x as i32, self.y + self.rect.y as i32);
        RECT { left: x, top: y, right: x + self.rect.w as i32, bottom: y + self.rect.h as i32 }
    }

    /// Icons only reach below a bar that lets windows use the whole screen. The handle and what stays in the corner leave them out: they
    /// would keep the graphics part loaded all day.
    fn behind(&self, i: usize, hidden: bool) -> Vec<(isize, RECT)> {
        behind(HWND(self.owner as _), self.area(), i > OVAL || self.from.is_some() && !hidden)
    }

    /// How it looks right now, with its blur and corner radius. `ink` is the shade of the text on it, 0 white to 1 dark.
    fn now(&self, ink: f32) -> (Form, f32, f32) {
        let tone = self.tone.unwrap_or_else(|| glass::opposite(glass::ink(ink)).map(|c| c as f32 / 255.0));
        let end = Form { rect: self.rect, scale: self.scale, look: self.look, shade: self.shade, tone, seen: 1.0 };
        match (&self.from, grown()) {
            (Some(from), t) if t != 1.0 => {
                let f = from.toward(&end, t);
                (f, sigma(f.look.frost * f.scale / 2.0), f.radius())
            }
            _ => (end, self.sigma, self.radius),
        }
    }
}

fn post(state: u32) {
    if STATE.swap(state, Relaxed) != state {
        unsafe { _ = PostMessageW(Some(HWND(HOME.load(Relaxed) as _)), crate::LENS_CHANGED, WPARAM(0), LPARAM(0)) };
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Constants {
    pub rect: [f32; 4],
    pub size: [f32; 2],
    pub scale: f32,
    pub sigma: f32,
    pub bend: f32,
    pub tint: f32,
    pub origin: [f32; 2],
    pub content: [f32; 2],
    pub dir: [f32; 2],
    pub tone: [f32; 4],
    pub radius: f32,
    pub count: f32,
    pub cap: f32,    // brightest the glass gets under white text, or minus the darkest under dark text. 0: no limit
    pub shrink: f32, // how many pixels of the screen one of the canvas is
    pub hue: [f32; 4],
    pub piece: [[f32; 8]; PIECES],
}

impl Default for Constants {
    fn default() -> Self {
        Constants { shrink: 1.0, ..unsafe { std::mem::zeroed() } } // only numbers
    }
}

pub struct Target {
    pub tex: ID3D11Texture2D,
    pub rtv: Option<ID3D11RenderTargetView>,
    pub srv: Option<ID3D11ShaderResourceView>,
}

struct Canvas {
    size: (i32, i32),
    wall: Target,
    scene: Target,
    blur: [Target; 2],
    probe: ID3D11Texture2D,
    fade: IDCompositionEffectGroup,
    swap: IDXGISwapChain1,
    _comp: (IDCompositionTarget, IDCompositionVisual),
}

pub struct Capture {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    frame: Option<(Direct3D11CaptureFrame, Option<ID3D11ShaderResourceView>)>,
    dirty: Option<RECT>, // what the last call of `follow` brought that is new, counted from the corner of the window
    pub size: SizeInt32,
    used: Instant,
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some((f, _)) = self.frame.take() {
            _ = f.Close();
        }
        _ = self.session.Close();
        _ = self.pool.Close();
    }
}

/// The graphics card with everything that glass takes, also for the settings window.
pub struct Kit {
    pub dev: ID3D11Device,
    pub ctx: ID3D11DeviceContext,
    pub comp: IDCompositionDevice,
    winrt: IDirect3DDevice,
    vs: Option<ID3D11VertexShader>,
    ps: [Option<ID3D11PixelShader>; 3], // copy, blur, glass
    cb: Option<ID3D11Buffer>,
    over: Option<ID3D11BlendState>,
    captures: HashMap<isize, std::result::Result<Capture, Instant>>, // Err: Windows refused to capture this one, and when
    every: i64, // least time between two pictures of a window, in ten millionths of a second
    arrived: fn(), // called from another thread when a captured window has changed
}

struct Lens {
    kit: Kit,
    hwnd: [HWND; N],
    hook: [HWINEVENTHOOK; 2],
    canvas: [Option<Canvas>; N],
}

impl Drop for Lens {
    fn drop(&mut self) {
        unsafe {
            self.hook.iter().for_each(|h| _ = UnhookWinEvent(*h));
            self.hwnd.iter().for_each(|h| _ = DestroyWindow(*h));
        }
    }
}

/// lens.hlsl, compiled beforehand: doing that at every start took a quarter of a second. The test below keeps them up to date.
const SHADERS: [(PCSTR, PCSTR, &[u8]); 4] = [
    (s!("vs"), s!("vs_5_0"), include_bytes!("shaders/vs.cso")),
    (s!("copy"), s!("ps_5_0"), include_bytes!("shaders/copy.cso")),
    (s!("blur"), s!("ps_5_0"), include_bytes!("shaders/blur.cso")),
    (s!("glass"), s!("ps_5_0"), include_bytes!("shaders/glass.cso")),
];

#[cfg(test)]
fn source() -> String {
    format!("#define BEZEL {:?}\n#define DISPERSION {:?}\n#define SATURATION {:?}\n#define SHADOW {:?}\n#define TILE_BEZEL {:?}\n#define PIECES {PIECES}\n{}",
        glass::BEZEL, glass::DISPERSION, glass::SATURATION, glass::SHADOW, glass::TILE_BEZEL, include_str!("lens.hlsl"))
}

pub fn compile(src: &str, entry: PCSTR, target: PCSTR) -> Result<Vec<u8>> {
    let (mut code, mut errors) = (None, None);
    unsafe {
        let done = D3DCompile(src.as_ptr() as _, src.len(), None, None, None, entry, target, 0, 0, &mut code, Some(&mut errors));
        let bytes = |b: &ID3DBlob| std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec();
        done.map_err(|e| Error::new(e.code(), errors.as_ref().map(|b| String::from_utf8_lossy(&bytes(b)).into_owned()).unwrap_or_default()))?;
        Ok(bytes(code.as_ref().unwrap()))
    }
}

/// Visible app windows below the pill, front to back, stopping at the first one that covers it completely. The desktop with its
/// icons comes last, if `desk` says so and there are any.
pub fn behind(owner: HWND, area: RECT, desk: bool) -> Vec<(isize, RECT)> {
    struct Walk {
        owner: HWND,
        area: RECT,
        below: bool,
        desktop: HWND,
        icons: bool,
        found: Vec<(isize, RECT)>,
    }
    unsafe extern "system" fn each(h: HWND, l: LPARAM) -> BOOL {
        unsafe {
            let w = &mut *(l.0 as *mut Walk);
            if !w.below {
                w.below = h == w.owner;
                return true.into();
            }
            if h == w.desktop {
                let mut r = RECT::default();
                if w.icons && GetWindowRect(h, &mut r).is_ok() { w.found.push((h.0 as isize, r)) }
                return false.into(); // after "Show desktop" there are windows below it
            }
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || GetWindowTextLengthW(h) == 0 {
                return true.into();
            }
            let mut r = RECT::default();
            if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, size_of::<RECT>() as u32).is_err() {
                return true.into();
            }
            let a = w.area;
            if r.left >= a.right || r.right <= a.left || r.top >= a.bottom || r.bottom <= a.top {
                return true.into();
            }
            // our own windows, and invisible full-screen overlays: those let clicks through or can never be activated
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let overlay = WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;
            if ex & WS_EX_TRANSPARENT.0 != 0 || ex & overlay == overlay || pid == GetCurrentProcessId() {
                return true.into();
            }
            let mut cloaked = 0u32;
            _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
            let mut class = [0u16; 32];
            let n = GetClassNameW(h, &mut class) as usize;
            if cloaked != 0 || matches!(String::from_utf16_lossy(&class[..n]).as_str(), "Progman" | "WorkerW") { // the one without icons
                return true.into();
            }
            w.found.push((h.0 as isize, r));
            let covers = r.left <= a.left && r.top <= a.top && r.right >= a.right && r.bottom >= a.bottom;
            (!covers && w.found.len() < 6).into()
        }
    }
    let mut w = Walk { owner, area, below: false, desktop: crate::win::desktop().unwrap_or_default(), icons: desk && crate::win::desktop_icons().is_some(), found: vec![] };
    unsafe { _ = EnumWindows(Some(each), LPARAM(&mut w as *mut _ as isize)) };
    w.found
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    match event {
        EVENT_SYSTEM_MOVESIZESTART => DRAGGING.store(true, Relaxed),
        EVENT_SYSTEM_MOVESIZEEND => DRAGGING.store(false, Relaxed),
        _ => {}
    }
    ring();
}

/// Around everything that is new in this picture. None if Windows does not say.
fn changed(f: &Direct3D11CaptureFrame) -> Option<RECT> {
    f.DirtyRegions().ok()?.into_iter().map(|r| RECT { left: r.X, top: r.Y, right: r.X + r.Width, bottom: r.Y + r.Height }).reduce(|a, b| join(Some(a), b))
}

fn join(a: Option<RECT>, b: RECT) -> RECT {
    a.map_or(b, |a| RECT { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) })
}

impl Kit {
    pub fn new(every: i64, arrived: fn()) -> Result<Self> {
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            let mut start = |with| D3D11CreateDevice(None, with, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None,
                D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx));
            start(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| start(D3D_DRIVER_TYPE_WARP))?; // slow, but better than no window
            let (dev, ctx): (ID3D11Device, ID3D11DeviceContext) = (dev.unwrap(), ctx.unwrap());
            _ = dev.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true); // capture uses it from its own threads
            let dxgi: IDXGIDevice = dev.cast()?;
            let winrt = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;
            let comp = DCompositionCreateDevice(&dxgi)?;
            let mut vs = None;
            dev.CreateVertexShader(SHADERS[0].2, None, Some(&mut vs))?;
            let mut ps = [None, None, None];
            for (p, (.., code)) in ps.iter_mut().zip(&SHADERS[1..]) {
                dev.CreatePixelShader(code, None, Some(p))?;
            }
            let mut cb = None;
            let desc = D3D11_BUFFER_DESC { ByteWidth: size_of::<Constants>() as u32, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
            dev.CreateBuffer(&desc, None, Some(&mut cb))?;
            let mut blend = D3D11_BLEND_DESC::default();
            blend.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE, DestBlend: D3D11_BLEND_INV_SRC_ALPHA, BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE, DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA, BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut over = None;
            dev.CreateBlendState(&blend, Some(&mut over))?;
            let mut smp = None;
            let desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_LINEAR_MIP_POINT,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP, AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX, ..Default::default()
            };
            dev.CreateSamplerState(&desc, Some(&mut smp))?;
            ctx.PSSetSamplers(0, Some(&[smp]));
            Ok(Kit { dev, ctx, comp, winrt, vs, ps, cb, over, captures: HashMap::new(), every, arrived })
        }
    }

    pub fn texture(&self, w: i32, h: i32, mips: u32, data: Option<&Image>) -> Result<Target> {
        let mut desc = D3D11_TEXTURE2D_DESC {
            Width: w as u32, Height: h as u32, MipLevels: mips, ArraySize: 1, Format: FORMAT,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
            ..Default::default()
        };
        if mips > 1 {
            desc.MiscFlags = D3D11_RESOURCE_MISC_GENERATE_MIPS.0 as u32;
        }
        let init = data.map(|i| D3D11_SUBRESOURCE_DATA { pSysMem: i.px.as_ptr() as _, SysMemPitch: w as u32 * 4, ..Default::default() });
        unsafe {
            let (mut tex, mut rtv, mut srv) = (None, None, None);
            self.dev.CreateTexture2D(&desc, init.as_ref().map(|i| i as *const _), Some(&mut tex))?;
            let tex: ID3D11Texture2D = tex.unwrap();
            self.dev.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
            self.dev.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
            Ok(Target { tex, rtv, srv })
        }
    }

    fn capture(&self, hwnd: isize) -> Result<Capture> {
        let interop: IGraphicsCaptureItemInterop = factory::<GraphicsCaptureItem, _>()?;
        let arrived = self.arrived;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForWindow(HWND(hwnd as _))? };
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&self.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            arrived();
            Ok(())
        }))?;
        let session = pool.CreateCaptureSession(&item)?;
        _ = session.SetIsCursorCaptureEnabled(false);
        _ = session.SetIsBorderRequired(false); // no yellow frame around the window
        _ = session.SetMinUpdateInterval(windows::Foundation::TimeSpan { duration: self.every });
        _ = session.SetDirtyRegionMode(GraphicsCaptureDirtyRegionMode::ReportOnly); // since Windows 11 24H2
        session.StartCapture()?;
        Ok(Capture { pool, session, frame: None, dirty: None, size, used: Instant::now() })
    }

    /// Sets the least time between two pictures, also for the windows that are captured already.
    pub fn pace(&mut self, every: i64) {
        if self.every != every {
            self.every = every;
            for c in self.captures.values().flatten() {
                _ = c.session.SetMinUpdateInterval(windows::Foundation::TimeSpan { duration: every });
            }
        }
    }

    /// Takes the newest frame of every captured window.
    fn receive(&mut self) -> Result<()> {
        for c in self.captures.values_mut().flatten() {
            c.dirty = None;
            // two buffers: hand the shown one back only when a newer one is waiting
            while let Ok(f) = c.pool.TryGetNextFrame() {
                let size = f.ContentSize()?;
                let new = if c.frame.is_some() && size == c.size { changed(&f) } else { None };
                c.dirty = Some(join(c.dirty, new.unwrap_or(RECT { left: 0, top: 0, right: size.Width, bottom: size.Height })));
                if let Some((old, _)) = c.frame.take() {
                    _ = old.Close();
                }
                if size != c.size && size.Width > 0 && size.Height > 0 {
                    _ = f.Close();
                    c.size = size;
                    c.pool.Recreate(&self.winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
                    continue;
                }
                unsafe {
                    let tex: ID3D11Texture2D = f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
                    let mut srv = None;
                    self.dev.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
                    c.frame = Some((f, srv));
                }
            }
        }
        Ok(())
    }

    /// Is there something new in the part of these windows that can be seen through glass at `area`? Most of what moves on a screen
    /// moves somewhere else, and then nothing has to be drawn.
    pub fn fresh(&self, windows: &[(isize, RECT)], area: RECT) -> bool {
        windows.iter().any(|(h, r)| matches!(self.captures.get(h), Some(Ok(Capture { dirty: Some(d), .. }))
            if r.left + d.left < area.right + REACH && r.left + d.right > area.left - REACH && r.top + d.top < area.bottom + REACH && r.top + d.bottom > area.top - REACH))
    }

    /// Captures these windows, and lets go of the ones that are gone for two seconds, so moving a window in and out does not
    /// restart it.
    pub fn follow(&mut self, now: &[isize], hidden: bool) -> Result<()> {
        for h in now {
            // Windows refuses while another program is moving our own window, so ask again
            if self.captures.get(h).is_none_or(|c| c.as_ref().is_err_and(|t| t.elapsed().as_secs() >= 1)) {
                let c = self.capture(*h).map_err(|_| Instant::now());
                self.captures.insert(*h, c);
            }
            if let Some(Ok(c)) = self.captures.get_mut(h) {
                c.used = Instant::now();
            }
        }
        self.captures.retain(|h, c| now.contains(h) || c.as_ref().is_ok_and(|c| c.used.elapsed().as_secs() < 2 && !hidden));
        self.receive()
    }

    /// Lets go of windows that are no longer behind, without taking new pictures of the others.
    pub fn keep(&mut self, now: &[(isize, RECT)]) {
        self.captures.retain(|h, _| now.iter().any(|n| n.0 == *h));
    }

    /// False until the first picture of that window has come. One that cannot be captured counts as ready.
    pub fn ready(&self, h: &isize) -> bool {
        !matches!(self.captures.get(h), Some(Ok(Capture { frame: None, .. })))
    }

    /// Paints the windows, given front to back, into `to`, whose corner lies at `at` on the screen.
    pub fn windows(&self, all: &[(isize, RECT)], at: (i32, i32), to: &Target, c: &mut Constants) {
        for (h, r) in all.iter().rev() {
            if let Some(Ok(Capture { frame: Some((_, srv)), size, .. })) = self.captures.get(h) {
                c.origin = [(r.left - at.0) as f32, (r.top - at.1) as f32];
                c.content = [size.Width as f32, size.Height as f32];
                self.pass(0, srv, &to.rtv, c);
            }
        }
    }

    /// Blurs `from` into the second of `to`.
    pub fn soften(&self, from: &Target, to: &[Target; 2], c: &mut Constants) {
        c.dir = [1.0, 0.0];
        self.pass(1, &from.srv, &to[0].rtv, c);
        c.dir = [0.0, 1.0];
        self.pass(1, &to[0].srv, &to[1].rtv, c);
    }

    pub fn pass(&self, shader: usize, from: &Option<ID3D11ShaderResourceView>, to: &Option<ID3D11RenderTargetView>, c: &Constants) {
        unsafe {
            self.ctx.UpdateSubresource(self.cb.as_ref().unwrap(), 0, None, c as *const _ as _, 0, 0);
            self.ctx.PSSetShaderResources(0, Some(&[None])); // a texture cannot be read while it is still a target
            self.ctx.OMSetRenderTargets(Some(&[to.clone()]), None);
            self.ctx.OMSetBlendState(if shader == 0 { self.over.as_ref() } else { None }, None, u32::MAX);
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: c.size[0], Height: c.size[1], MaxDepth: 1.0, ..Default::default() }]));
            self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(self.vs.as_ref(), None);
            self.ctx.PSSetShader(self.ps[shader].as_ref(), None);
            self.ctx.PSSetConstantBuffers(0, Some(&[self.cb.clone()]));
            self.ctx.PSSetShaderResources(0, Some(&[from.clone()]));
            self.ctx.Draw(3, 0);
        }
    }
}

impl Lens {
    fn new() -> Result<Self> {
        unsafe {
            unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
                unsafe { DefWindowProcW(h, m, w, l) }
            }
            let inst = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: inst, lpszClassName: w!("SqueegeeLens"), ..Default::default() });
            let make = || CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                w!("SqueegeeLens"), w!(""), WS_POPUP, 0, 0, 1, 1, None, None, Some(inst), None);
            let hwnd = [make()?, make()?, make()?, make()?, make()?];
            for h in hwnd {
                SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA)?; // layered only so that clicks pass through
            }
            let hook = |a, b| SetWinEventHook(a, b, None, Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS);
            Ok(Lens {
                kit: Kit::new(FAST, ring)?, hwnd, hook: [hook(EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND), hook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND)],
                canvas: [const { None }; N],
            })
        }
    }

    fn build(&self, i: usize, p: &Pill) -> Result<Canvas> {
        let (w, h) = (p.back.w, p.back.h);
        unsafe {
            let probe_desc = D3D11_TEXTURE2D_DESC {
                Width: (w >> MIP).max(1) as u32, Height: (h >> MIP).max(1) as u32, MipLevels: 1, ArraySize: 1, Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, Usage: D3D11_USAGE_STAGING,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..Default::default()
            };
            let mut probe = None;
            self.kit.dev.CreateTexture2D(&probe_desc, None, Some(&mut probe))?;
            let factory: IDXGIFactory2 = self.kit.dev.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w as u32, Height: h as u32, Format: FORMAT, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2, Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD, AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED, ..Default::default()
            };
            let swap = factory.CreateSwapChainForComposition(&self.kit.dev, &desc, None)?;
            let target = self.kit.comp.CreateTargetForHwnd(self.hwnd[i], true)?;
            let visual = self.kit.comp.CreateVisual()?;
            visual.SetContent(&swap)?;
            let fade = self.kit.comp.CreateEffectGroup()?;
            visual.SetEffect(&fade)?;
            target.SetRoot(&visual)?;
            self.kit.comp.Commit()?;
            Ok(Canvas {
                size: (w, h),
                wall: self.kit.texture(w, h, 1, Some(&p.back))?,
                scene: self.kit.texture(w, h, MIP + 1, None)?,
                blur: [self.kit.texture(w, h, 1, None)?, self.kit.texture(w, h, 1, None)?],
                probe: probe.unwrap(), fade, swap, _comp: (target, visual),
            })
        }
    }

    /// `ink` is the shade of the text on it, 0 white to 1 dark.
    fn draw(&self, i: usize, p: &Pill, windows: &[(isize, RECT)], ink: f32) -> Result<()> {
        let cv = self.canvas[i].as_ref().unwrap();
        let (w, h) = (cv.size.0 as f32, cv.size.1 as f32);
        let (f, sigma, radius) = p.now(ink);
        let [r, g, b] = f.tone;
        let mut c = Constants {
            rect: [f.rect.x, f.rect.y, f.rect.w, f.rect.h], size: [w, h], scale: f.scale, sigma, radius,
            bend: f.look.bend, tint: f.look.tint, content: [w, h], tone: [r, g, b, f.shade],
            hue: [f.look.hue[0], f.look.hue[1], f.look.hue[2], f.look.glow], ..Default::default()
        };
        if i == PANEL {
            let inside = &INSIDE.lock().unwrap().1;
            c.count = inside.len().min(PIECES) as f32;
            c.piece.iter_mut().zip(inside).for_each(|(to, from)| *to = *from);
        }
        self.kit.pass(0, &cv.wall.srv, &cv.scene.rtv, &c);
        self.kit.windows(windows, (p.x, p.y), &cv.scene, &mut c);
        self.kit.soften(&cv.scene, &cv.blur, &mut c);
        unsafe {
            let back: ID3D11Texture2D = cv.swap.GetBuffer(0)?;
            let mut rtv = None;
            self.kit.dev.CreateRenderTargetView(&back, None, Some(&mut rtv))?;
            self.kit.pass(2, &cv.blur[1].srv, &rtv, &c);
            self.kit.ctx.OMSetRenderTargets(None, None);
            cv.swap.Present(0, DXGI_PRESENT(0)).ok()
        }
    }

    /// Average brightness behind the glass, 0 to 1.
    fn brightness(&self, i: usize, p: &Pill) -> Result<f32> {
        let cv = self.canvas[i].as_ref().unwrap();
        unsafe {
            self.kit.ctx.GenerateMips(cv.scene.srv.as_ref().unwrap());
            self.kit.ctx.CopySubresourceRegion(&cv.probe, 0, 0, 0, 0, &cv.scene.tex, MIP, None);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.kit.ctx.Map(&cv.probe, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let at = |v: f32| v as usize >> MIP;
            let r = p.from.as_ref().filter(|_| p.stays && grown() == 0.0).map_or(&p.rect, |f| &f.rect);
            let (x0, x1) = (at(r.x) + 1, at(r.x + r.w).max(at(r.x) + 2));
            let (y0, y1) = (at(r.y) + 1, at(r.y + r.h).max(at(r.y) + 2));
            let mut img = Image::new((x1 - x0) as i32, (y1 - y0) as i32);
            for y in y0..y1 {
                for x in x0..x1 {
                    img.px[(y - y0) * (x1 - x0) + x - x0] = *((m.pData as *const u8).add(y * m.RowPitch as usize) as *const u32).add(x);
                }
            }
            self.kit.ctx.Unmap(&cv.probe, 0);
            Ok(img.brightness())
        }
    }

    fn run(&mut self) -> Result<()> {
        let (mut version, mut pills, mut hidden) = (0, Pills::default(), false);
        let mut last: [Vec<(isize, RECT)>; N] = Default::default();
        let mut live = [false; N];
        let mut dark = [false; N];
        let mut ink = [0f32; N]; // follows `dark` slowly
        let mut stepped = Instant::now();
        let mut hide_at = [None::<Instant>; N];
        let mut inside = 0; // version of the pieces
        let mut size = 1.0; // see `grow`
        let mut seen = [256; N]; // how much of each can be seen, as last set
        let mut unmeasured = [false; N];
        let mut measured = Instant::now();
        let mut moved = Instant::now();
        let mut needed = Instant::now();
        loop {
            let mut m = MSG::default();
            while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&m) };
            }
            let mut redraw = [false; N];
            let count = INSIDE.lock().unwrap().0;
            let pieces = std::mem::replace(&mut inside, count) != count;
            let mut new = None;
            {
                let s = SHARED.lock().unwrap();
                if s.version != version {
                    (version, hidden) = (s.version, s.hidden);
                    new = Some(s.pills.clone());
                }
            }
            for (i, p) in new.into_iter().flatten().enumerate() {
                if p.as_ref().map(Arc::as_ptr) == pills[i].as_ref().map(Arc::as_ptr) {
                    continue; // opening a panel leaves the pills alone
                }
                self.canvas[i] = None; // one composition target per window
                match &p {
                    Some(p) => {
                        self.canvas[i] = Some(self.build(i, p)?);
                        redraw[i] = true;
                        seen[i] = 256;
                        if i >= PANEL {
                            dark[i] = p.dark;
                            ink[i] = p.dark as u8 as f32;
                        }
                    }
                    None => {
                        unsafe { _ = ShowWindow(self.hwnd[i], SW_HIDE) };
                        (live[i], hide_at[i], unmeasured[i]) = (false, None, false);
                    }
                }
                pills[i] = p;
            }
            if pills.iter().all(|p| p.is_none()) {
                return Ok(());
            }

            let mut now: [Vec<(isize, RECT)>; N] = Default::default();
            for (i, p) in pills.iter().enumerate() {
                now[i] = p.as_ref().filter(|p| on_screen(i, p, hidden)).map(|p| p.behind(i, hidden)).unwrap_or_default();
            }
            let easy = hidden && pills[PANEL].is_none() && pills[POPUP].is_none();
            self.kit.pace(if easy { EASY } else { FAST });
            for i in 0..N {
                let (Some(c), Some(p)) = (&self.canvas[i], &pills[i]) else { continue };
                let form = (p.now(0.0).0.seen * 255.0) as u32;
                let want = match i { OVAL | POPUP => SEEN[i].load(Relaxed), STATUS => form * SEEN[i].load(Relaxed) / 255, _ => form };
                if std::mem::replace(&mut seen[i], want) != want {
                    unsafe {
                        c.fade.SetOpacity2(want as f32 / 255.0)?;
                        self.kit.comp.Commit()?;
                    }
                }
            }
            if now.iter().any(|n| !n.is_empty()) {
                needed = Instant::now();
            } else if needed.elapsed().as_secs() >= if grown() < 1.0 { AWAY } else { UNLOAD } {
                return Ok(());
            }
            self.kit.follow(&now.iter().flatten().map(|n| n.0).collect::<Vec<_>>(), easy)?;
            let to = grown();
            let grows = std::mem::replace(&mut size, to) != to;
            if now != last || grows {
                moved = Instant::now();
            }

            let step = stepped.elapsed().as_secs_f32().min(0.05) / crate::FADE;
            stepped = Instant::now();
            let mut fading = false;
            for i in 0..N {
                let Some(p) = &pills[i] else { continue };
                let grows = grows && i < OVAL;
                let goal = dark[i] as u8 as f32;
                let fade = ink[i] != goal && p.shade > 0.0;
                ink[i] = if fade { ink[i] + (goal - ink[i]).clamp(-step, step) } else { goal };
                fading |= fade;
                // wait for the first picture, or the window would flash as wallpaper
                let ready = !now[i].is_empty() && now[i].iter().all(|(h, _)| self.kit.ready(h));
                if ready && (redraw[i] || grows || self.kit.fresh(&now[i], p.area()) || fade || (pieces && i == PANEL) || !live[i] || now[i] != last[i]) {
                    self.draw(i, p, &now[i], ink[i])?;
                    unmeasured[i] = i != OVAL; // no text on it
                    if !live[i] || redraw[i] {
                        unsafe {
                            _ = SetWindowPos(self.hwnd[i], Some(HWND(p.owner as _)), p.x, p.y, p.back.w, p.back.h, SWP_NOACTIVATE | SWP_SHOWWINDOW);
                        }
                        hide_at[i] = None;
                    }
                    live[i] = true;
                } else if now[i].is_empty() && live[i] {
                    live[i] = false;
                    hide_at[i] = Some(Instant::now() + Duration::from_millis(80)); // let the bar put its own glass back first
                }
                if hide_at[i].is_some_and(|t| t <= Instant::now()) {
                    unsafe { _ = ShowWindow(self.hwnd[i], SW_HIDE) };
                    hide_at[i] = None;
                }
            }
            if (0..N).any(|i| live[i] && unmeasured[i]) && measured.elapsed().as_millis() > 150 {
                for i in 0..N {
                    if live[i] && unmeasured[i] && let Some(p) = &pills[i] {
                        let b = self.brightness(i, p)?;
                        dark[i] = b > if dark[i] { 0.52 } else { 0.62 }; // a gap, so text does not flicker
                        unmeasured[i] = false;
                    }
                }
                measured = Instant::now();
            }
            post((0..N).fold(0, |s, i| s | (live[i] as u32) << i | (dark[i] as u32) << (i + N)));
            last = now;

            let busy = fading || moved.elapsed().as_millis() < 300 || (DRAGGING.load(Relaxed) && moved.elapsed().as_secs() < 2);
            if busy {
                unsafe { _ = DwmFlush() }; // once per screen refresh while something moves
            } else {
                let ms = if hide_at.iter().any(|h| h.is_some()) { 20 } else if DRAGGING.load(Relaxed) || (live.contains(&true) && !easy) { 60 } else if live.contains(&true) { 150 } else { 250 };
                unsafe { MsgWaitForMultipleObjects(Some(&[bell()]), false, ms, QS_ALLINPUT) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stands in for a video or a game behind the glass, to measure what that costs: `look.exe moving_window --ignored`, with
    /// STAGE="left top width height seconds share load capped". `share` is how much of its height changes (in percent, from the top),
    /// `load` how hard every picture is, `capped` 1 for one picture per refresh and 0 for as many as it can.
    #[test]
    #[ignore]
    fn moving_window() {
        let v: Vec<i32> = std::env::var("STAGE").unwrap().split(' ').map(|v| v.parse().unwrap()).collect();
        let [x, y, w, h, seconds, share, load, capped] = v[..] else { panic!("eight numbers") };
        unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        unsafe {
            _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let inst = GetModuleHandleW(None).unwrap().into();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: inst, lpszClassName: w!("SqueegeeStage"), ..Default::default() });
            let hwnd = CreateWindowExW(if capped == 1 { WS_EX_NOACTIVATE | WS_EX_APPWINDOW } else { WS_EX_APPWINDOW }, w!("SqueegeeStage"), w!("Moving window"), WS_POPUP, x, y, w, h, None, None, Some(inst), None).unwrap();
            let kit = Kit::new(0, || {}).unwrap();
            let factory: IDXGIFactory2 = kit.dev.cast::<IDXGIDevice>().unwrap().GetAdapter().unwrap().GetParent().unwrap();
            let desc = DXGI_SWAP_CHAIN_DESC1 { Width: w as u32, Height: h as u32, Format: FORMAT, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 3, SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL, Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32, ..Default::default() };
            let swap = factory.CreateSwapChainForHwnd(&kit.dev, hwnd, &desc, None, None).unwrap();
            _ = SetWindowPos(hwnd, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            if capped == 0 { _ = SetForegroundWindow(hwnd) } // like a game that is being played
            let work = [kit.texture(w, h, 1, None).unwrap(), kit.texture(w, h, 1, None).unwrap()];
            let ctx: ID3D11DeviceContext1 = kit.ctx.cast().unwrap();
            let (start, mut frames, mut times) = (Instant::now(), 0u32, vec![]);
            let mut last = start;
            while start.elapsed().as_secs_f32() < seconds as f32 {
                let mut m = MSG::default();
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); }
                let c = Constants { size: [w as f32, h as f32], sigma: 16.0, ..Default::default() };
                for i in 0..load { kit.pass(1, &work[i as usize % 2].srv, &work[1 - i as usize % 2].rtv, &c) }
                let back: ID3D11Texture2D = swap.GetBuffer(0).unwrap();
                let mut rtv = None;
                kit.dev.CreateRenderTargetView(&back, None, Some(&mut rtv)).unwrap();
                let rows = RECT { left: 0, top: 0, right: w, bottom: h * share / 100 };
                let t = start.elapsed().as_secs_f32();
                if frames < 4 { kit.ctx.ClearRenderTargetView(rtv.as_ref().unwrap(), &[0.1, 0.1, 0.1, 1.0]) }
                ctx.ClearView(rtv.as_ref().unwrap(), &[0.2 + 0.1 * (t * 3.0).sin(), 0.3, 0.4, 1.0], Some(&[rows]));
                let x = (t * 600.0) as i32 % w;
                ctx.ClearView(rtv.as_ref().unwrap(), &[0.8, 0.7, 0.2, 1.0], Some(&[RECT { left: x, right: (x + 80).min(w), ..rows }]));
                let mut dirty = [rows];
                let some = DXGI_PRESENT_PARAMETERS { DirtyRectsCount: (share < 100 && frames > 4) as u32, pDirtyRects: dirty.as_mut_ptr(), ..Default::default() };
                swap.Present1(capped as u32, if capped == 1 { DXGI_PRESENT(0) } else { DXGI_PRESENT_ALLOW_TEARING }, &some).ok().unwrap();
                frames += 1;
                times.push(last.elapsed().as_secs_f32() * 1000.0);
                last = Instant::now();
            }
            times.sort_by(f32::total_cmp);
            println!("{:.1} pictures a second, slowest 1% {:.2} ms", frames as f32 / start.elapsed().as_secs_f32(), times[times.len() * 99 / 100]);
            _ = DestroyWindow(hwnd);
        }
    }

    /// After a change in lens.hlsl or glass.rs this writes the new shaders and fails once; build again and it passes.
    #[test]
    fn shaders_are_up_to_date() {
        let src = source();
        let old: Vec<String> = SHADERS.iter().filter_map(|(name, target, code)| {
            let (new, name) = (compile(&src, *name, *target).unwrap(), unsafe { name.to_string() }.unwrap());
            (new != *code).then(|| {
                std::fs::write(format!("{}/src/shaders/{name}.cso", env!("CARGO_MANIFEST_DIR")), new).unwrap();
                name
            })
        }).collect();
        assert!(old.is_empty(), "written anew, build again: {old:?}");
    }
}
