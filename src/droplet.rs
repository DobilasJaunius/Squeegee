//! The icon of an app that starts flies to the middle of the screen, drops in like water, and waves of glass run outward.
//! An icon that is held follows the mouse as a drop of water, and falls in where it is let go.
//!
//! One click-through window over everything, on its own thread. The screen below is captured live, so nothing freezes while
//! the waves pass. The graphics part loads when the mouse comes to the dock, and goes again when it has not been needed for a while.
use crate::glass::Image;
use crate::{lens, win};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::{Common::*, *};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromRect};
use windows::Win32::System::Com::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, Result, factory, s, w};

const FLY: f32 = 0.42; // seconds in the air
const SINK: f32 = 0.13;
const WAVES: f32 = 0.95;
const TAP: f32 = 0.46; // the small wave
const UNLOAD: u64 = 20;
pub const HOME: f32 = 0.26; // seconds for the way back to the dock

pub struct Job {
    pub icon: Image,
    pub from: (f32, f32), // middle of the icon on the screen
    pub half: f32,        // half its size there
    pub scale: f32,
    pub held: bool, // follows the mouse until `release`
    pub tap: bool,  // no drop at all, only a small quick wave from `from`
}

#[derive(Clone, Copy)]
pub enum End {
    Fall,
    Home((f32, f32)), // back to its place in the dock
}
static END: Mutex<Option<End>> = Mutex::new(None);
static AIM: Mutex<Option<[f32; 4]>> = Mutex::new(None);

/// Shows with a sheet of glass which part of the screen the window would fill.
pub fn aim(at: Option<RECT>) {
    *AIM.lock().unwrap() = at.map(|r| [r.left, r.top, r.right - r.left, r.bottom - r.top].map(|v| v as f32));
}

struct Work {
    running: bool,
    thread: u32,
    job: Option<Job>,
}
static WORK: Mutex<Work> = Mutex::new(Work { running: false, thread: 0, job: None });

/// Call when a click may come soon, so it need not wait for the graphics card.
pub fn warm() {
    wake(None);
}

pub fn play(job: Job) {
    *END.lock().unwrap() = None;
    wake(Some(job));
}

/// A small wave, for switching between windows. Short and weak, because that happens all the time.
pub fn ripple(from: (f32, f32), scale: f32) {
    play(Job { icon: Image::new(1, 1), from, half: 0.0, scale, held: false, tap: true });
}

/// The held icon was let go.
pub fn release(end: End) {
    aim(None);
    *END.lock().unwrap() = Some(end);
}

fn wake(job: Option<Job>) {
    let mut w = WORK.lock().unwrap();
    if job.is_some() {
        w.job = job;
    }
    if !w.running {
        w.running = true;
        std::thread::spawn(thread);
    } else if w.thread != 0 {
        unsafe { _ = PostThreadMessageW(w.thread, WM_NULL, WPARAM(0), LPARAM(0)) };
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Constants {
    middle: [f32; 2],
    drop: [f32; 2],
    flight: [f32; 2],
    bead: f32,
    icon: f32,
    size: [f32; 2],
    stretch: f32,
    scale: f32,
    front: f32,
    power: f32,
    seen: f32,
    fade: f32,
    zone: [f32; 4],
    shown: f32, // how much of it, 0 to 1
    unused: [f32; 3],
}

fn smooth(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    v * v * (3.0 - 2.0 * v)
}

/// The drop goes under at `at` and the waves spread, `after` seconds ago. `c` is how it was in the air. None when it is over.
fn fall(mut c: Constants, at: [f32; 2], after: f32) -> Option<Constants> {
    let ([w, h], k) = (c.size, after / WAVES);
    if k >= 1.0 {
        return None;
    }
    let sunk = smooth(after / SINK);
    (c.middle, c.drop) = (at, at);
    c.icon *= 1.0 - 0.75 * sunk;
    c.bead *= 1.0 - 0.6 * sunk;
    c.fade = 1.0 - sunk;
    let corner = at[0].max(w - at[0]).hypot(at[1].max(h - at[1])); // the one farthest away
    c.front = (corner + 60.0 * c.scale) * (1.0 - (1.0 - k).powf(1.7));
    c.power = (1.0 - k).powf(1.3) * smooth(after / 0.05);
    Some(c)
}

/// A drop that hangs on the mouse by a spring.
struct Hand {
    at: [f32; 2],
    v: [f32; 2],
    dir: [f32; 2],     // the way it is stretched
    stretch: (f32, f32), // and its speed
    swell: (f32, f32), // 0 = as in the dock, 1 = full size
    end: Option<(End, f32, Constants)>,
}

impl Hand {
    fn new(j: &Job) -> Self {
        Hand { at: [j.from.0, j.from.1], v: [0.0; 2], dir: [0.0, 1.0], stretch: (1.0, 0.0), swell: (0.0, 0.0), end: None }
    }

    fn moment(&mut self, j: &Job, (w, h): (f32, f32), mouse: [f32; 2], end: Option<End>, dt: f32) -> Option<Constants> {
        if let Some((end, t, c)) = &mut self.end {
            *t += dt;
            return match *end {
                End::Fall => fall(*c, c.drop, *t),
                End::Home(to) => {
                    let (k, mut c) = (smooth(*t / HOME), *c);
                    c.drop = [c.drop[0] + (to.0 - c.drop[0]) * k, c.drop[1] + (to.1 - c.drop[1]) * k];
                    c.icon += (j.half - c.icon) * k;
                    c.bead += (j.half * 0.8 - c.bead) * k; // hidden behind the icon at the end
                    c.stretch += (1.0 - c.stretch) * k;
                    (*t < HOME + 0.03).then_some(c) // the dock shows its own icon by then
                }
            };
        }
        let spring = |x: &mut f32, v: &mut f32, to: f32, stiff: f32, damp: f32| {
            for _ in 0..4 {
                *v += ((to - *x) * stiff - *v * damp) * dt / 4.0;
                *x += *v * dt / 4.0;
            }
        };
        for i in 0..2 {
            spring(&mut self.at[i], &mut self.v[i], mouse[i], 620.0, 36.0);
        }
        let speed = self.v[0].hypot(self.v[1]);
        if speed > 60.0 * j.scale {
            let same = if self.v[0] * self.dir[0] + self.v[1] * self.dir[1] < 0.0 { -1.0 } else { 1.0 };
            let turn = (dt * 18.0).min(1.0);
            let d: [f32; 2] = std::array::from_fn(|i| self.dir[i] + (self.v[i] / speed * same - self.dir[i]) * turn);
            let l = d[0].hypot(d[1]).max(0.01);
            self.dir = [d[0] / l, d[1] / l];
        }
        spring(&mut self.stretch.0, &mut self.stretch.1, 1.0 + (speed / (2600.0 * j.scale)).min(0.5), 380.0, 13.0); // wobbles when it stops
        spring(&mut self.swell.0, &mut self.swell.1, 1.0, 330.0, 21.0); // pops out a little too far
        let icon = j.half + (30.0 * j.scale - j.half) * self.swell.0;
        let c = Constants { middle: self.at, drop: self.at, flight: self.dir, icon, bead: icon * (1.0 + 0.6 * self.swell.0), size: [w, h],
            stretch: self.stretch.0.clamp(0.72, 1.6), scale: j.scale, fade: 1.0, ..Default::default() };
        self.end = end.map(|e| (e, 0.0, c));
        Some(c)
    }
}

/// Everything about the moment `t` seconds after the click. None when it is over.
fn moment(j: &Job, (w, h): (f32, f32), t: f32) -> Option<Constants> {
    let s = j.scale;
    let middle = [w / 2.0, h / 2.0];
    let mut c = Constants { middle, size: [w, h], scale: s, stretch: 1.0, flight: [0.0, 1.0], fade: 1.0, ..Default::default() };
    if j.tap {
        let (at, k) = ([j.from.0, j.from.1], t / TAP);
        (c.middle, c.drop, c.fade) = (at, at, 0.0);
        c.front = (at[0].max(w - at[0]).hypot(at[1].max(h - at[1])) + 60.0 * s) * (1.0 - (1.0 - k).max(0.0).powf(1.6));
        c.power = 0.42 * (1.0 - k).max(0.0).powf(1.2) * smooth(t / 0.04);
        return (k < 1.0).then_some(c);
    }
    // thrown so that it rises a little above the middle, then falls in
    let u = (t / FLY).min(1.0);
    let climb = j.from.1 - middle[1];
    let top = climb.max(0.0) + 90.0 * s;
    let speed = 2.0 * top + 2.0 * (top * (top - climb)).sqrt();
    let pull = speed * speed / (4.0 * top);
    c.drop = [j.from.0 + (middle[0] - j.from.0) * u, j.from.1 - (speed * u - pull * u * u)];
    let v = [middle[0] - j.from.0, 2.0 * pull * u - speed];
    let fast = v[0].hypot(v[1]).max(1.0);
    c.flight = [v[0] / fast, v[1] / fast];
    c.stretch = 1.0 + 0.22 * (fast / speed.abs().max(1.0)).min(1.0) * smooth(u * 5.0);
    c.icon = j.half + (30.0 * s - j.half) * smooth(u);
    c.bead = c.icon * (1.0 + 0.55 * smooth(u * 3.0));
    if t > FLY { fall(c, middle, t - FLY) } else { Some(c) }
}

pub struct Gpu {
    dev: ID3D11Device,
    ctx: ID3D11DeviceContext,
    vs: Option<ID3D11VertexShader>,
    ps: Option<ID3D11PixelShader>,
    cb: Option<ID3D11Buffer>,
}
pub type View = Option<ID3D11ShaderResourceView>;

impl Gpu {
    /// `src` has a full-screen triangle `vs` and a pixel shader `main`, with `bytes` of constants.
    pub fn new(src: &str, bytes: usize) -> Result<Self> {
        unsafe {
            let (mut dev, mut ctx) = (None, None);
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None,
                D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx))?;
            let (dev, ctx): (ID3D11Device, ID3D11DeviceContext) = (dev.unwrap(), ctx.unwrap());
            _ = dev.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true); // capture uses it from its own threads
            let (mut vs, mut ps, mut cb, mut smp) = (None, None, None, None);
            dev.CreateVertexShader(&lens::compile(src, s!("vs"), s!("vs_5_0"))?, None, Some(&mut vs))?;
            dev.CreatePixelShader(&lens::compile(src, s!("main"), s!("ps_5_0"))?, None, Some(&mut ps))?;
            let desc = D3D11_BUFFER_DESC { ByteWidth: bytes as u32, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
            dev.CreateBuffer(&desc, None, Some(&mut cb))?;
            let desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP, AddressV: D3D11_TEXTURE_ADDRESS_CLAMP, AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX, ..Default::default()
            };
            dev.CreateSamplerState(&desc, Some(&mut smp))?;
            ctx.PSSetSamplers(0, Some(&[smp]));
            Ok(Gpu { dev, ctx, vs, ps, cb })
        }
    }

    fn view(&self, tex: &ID3D11Texture2D) -> Result<View> {
        let mut v = None;
        unsafe { self.dev.CreateShaderResourceView(tex, None, Some(&mut v))? };
        Ok(v)
    }

    pub fn upload(&self, i: &Image) -> Result<View> {
        let desc = D3D11_TEXTURE2D_DESC { Width: i.w as u32, Height: i.h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..Default::default() };
        let data = D3D11_SUBRESOURCE_DATA { pSysMem: i.px.as_ptr() as _, SysMemPitch: i.w as u32 * 4, ..Default::default() };
        let mut tex = None;
        unsafe { self.dev.CreateTexture2D(&desc, Some(&data), Some(&mut tex))? };
        self.view(tex.as_ref().unwrap())
    }

    pub fn draw<T>(&self, to: &ID3D11Texture2D, c: &T, [w, h]: [f32; 2], under: &View, art: &View) -> Result<()> {
        unsafe {
            let mut rtv = None;
            self.dev.CreateRenderTargetView(to, None, Some(&mut rtv))?;
            self.ctx.UpdateSubresource(self.cb.as_ref().unwrap(), 0, None, c as *const _ as _, 0, 0);
            self.ctx.OMSetRenderTargets(Some(&[rtv]), None);
            self.ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: w, Height: h, MaxDepth: 1.0, ..Default::default() }]));
            self.ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.ctx.VSSetShader(self.vs.as_ref(), None);
            self.ctx.PSSetShader(self.ps.as_ref(), None);
            self.ctx.PSSetConstantBuffers(0, Some(&[self.cb.clone()]));
            self.ctx.PSSetShaderResources(0, Some(&[under.clone(), art.clone()]));
            self.ctx.Draw(3, 0);
            self.ctx.PSSetShaderResources(0, Some(&[None, None]));
            self.ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }
}

#[cfg(test)]
impl Gpu {
    /// Draws off screen and reads it back.
    pub fn picture<T>(&self, c: &T, [w, h]: [f32; 2], under: &View, art: &View) -> Image {
        let mut desc = D3D11_TEXTURE2D_DESC { Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, ..Default::default() };
        let mut img = Image::new(w as i32, h as i32);
        unsafe {
            let (mut to, mut back) = (None, None);
            self.dev.CreateTexture2D(&desc, None, Some(&mut to)).unwrap();
            (desc.Usage, desc.BindFlags, desc.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
            self.dev.CreateTexture2D(&desc, None, Some(&mut back)).unwrap();
            let (to, back) = (to.unwrap(), back.unwrap());
            self.draw(&to, c, [w, h], under, art).unwrap();
            self.ctx.CopyResource(&back, &to);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(&back, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            for (y, row) in img.px.chunks_mut(w as usize).enumerate() {
                row.copy_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize) as *const u32, w as usize));
            }
            self.ctx.Unmap(&back, 0);
        }
        img
    }
}

/// The screen, live, without our own window over it.
pub struct Watch {
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    frame: Option<(Direct3D11CaptureFrame, View)>,
}

impl Watch {
    pub fn new(gpu: &Gpu, area: RECT) -> Result<Self> {
        let winrt: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&gpu.dev.cast::<IDXGIDevice>()?)? }.cast()?;
        let interop: IGraphicsCaptureItemInterop = factory::<GraphicsCaptureItem, _>()?;
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(MonitorFromRect(&area, MONITOR_DEFAULTTOPRIMARY))? };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&winrt, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, item.Size()?)?;
        let session = pool.CreateCaptureSession(&item)?;
        _ = session.SetIsCursorCaptureEnabled(false);
        _ = session.SetIsBorderRequired(false);
        _ = session.SetMinUpdateInterval(windows::Foundation::TimeSpan { duration: 50_000 });
        session.StartCapture()?;
        Ok(Watch { pool, session, frame: None })
    }

    pub fn newest(&mut self, gpu: &Gpu) -> Result<View> {
        while let Ok(f) = self.pool.TryGetNextFrame() {
            if let Some((old, _)) = self.frame.take() {
                _ = old.Close();
            }
            let tex: ID3D11Texture2D = unsafe { f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()? };
            self.frame = Some((f, gpu.view(&tex)?));
        }
        Ok(self.frame.as_ref().and_then(|f| f.1.clone()))
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some((f, _)) = self.frame.take() {
            _ = f.Close();
        }
        _ = self.session.Close();
        _ = self.pool.Close();
    }
}

type Comp = (IDCompositionDevice, IDCompositionTarget, IDCompositionVisual);

/// Something to draw on that fills a window and lets what is behind it through.
pub fn compose(gpu: &Gpu, hwnd: HWND, size: (i32, i32)) -> Result<(IDXGISwapChain1, Comp)> {
    unsafe {
        let dxgi: IDXGIDevice = gpu.dev.cast()?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: size.0 as u32, Height: size.1 as u32, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2, Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD, AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED, ..Default::default()
        };
        let swap = dxgi.GetAdapter()?.GetParent::<IDXGIFactory2>()?.CreateSwapChainForComposition(&gpu.dev, &desc, None)?;
        let comp: IDCompositionDevice = DCompositionCreateDevice(&dxgi)?;
        let (target, visual) = (comp.CreateTargetForHwnd(hwnd, true)?, comp.CreateVisual()?);
        visual.SetContent(&swap)?;
        target.SetRoot(&visual)?;
        comp.Commit()?;
        Ok((swap, (comp, target, visual)))
    }
}

struct Stage {
    gpu: Gpu,
    swap: IDXGISwapChain1,
    area: RECT, // the screen it covers
    hwnd: HWND,
    _comp: Comp,
}

impl Drop for Stage {
    fn drop(&mut self) {
        unsafe { _ = DestroyWindow(self.hwnd) };
    }
}

fn pump() {
    let mut m = MSG::default();
    while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
        unsafe { DispatchMessageW(&m) };
    }
}

impl Stage {
    fn new(area: RECT) -> Result<Self> {
        unsafe extern "system" fn plain(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        unsafe {
            let gpu = Gpu::new(include_str!("droplet.hlsl"), size_of::<Constants>())?;
            let size = (area.right - area.left, area.bottom - area.top);
            let inst = GetModuleHandleW(None)?.into();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: inst, lpszClassName: w!("SqueegeeDroplet"), ..Default::default() });
            let hwnd = CreateWindowExW(WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
                w!("SqueegeeDroplet"), w!(""), WS_POPUP, area.left, area.top, size.0, size.1, None, None, Some(inst), None)?;
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)?; // or the waves would show themselves
            let (swap, _comp) = compose(&gpu, hwnd, size)?;
            Ok(Stage { gpu, swap, area, hwnd, _comp })
        }
    }

    /// Returns when it is over, or when the next app was clicked. Gives the time of each frame, for the tests.
    /// ponytail: a held drop is only drawn on the screen it came from, though it can be let go on any.
    fn play(&self, job: &Job) -> Result<Vec<f32>> {
        let (a, w, h) = (self.area, self.area.right - self.area.left, self.area.bottom - self.area.top);
        let (size, (left, top)) = ((w as f32, h as f32), (a.left as f32, a.top as f32));
        let job = &Job { icon: job.icon.clone(), from: (job.from.0 - left, job.from.1 - top), ..*job };
        let art = self.gpu.upload(&job.icon)?;
        let mut watch = Watch::new(&self.gpu, self.area)?;
        let (from, mut shown, mut frames) = (Instant::now(), false, vec![]);
        let mut hand = job.held.then(|| Hand::new(job));
        let (mut last, mut zone, mut on) = (0.0, [0f32; 4], 0f32);
        loop {
            let t = from.elapsed().as_secs_f32();
            let dt = (t - last).min(0.03);
            last = t;
            let next = WORK.lock().unwrap().job.is_some();
            let c = match &mut hand {
                None => moment(job, size, t),
                Some(hand) => {
                    let mut m = POINT::default();
                    unsafe { _ = GetCursorPos(&mut m) };
                    let end = END.lock().unwrap().map(|e| if let End::Home(p) = e { End::Home((p.0 - left, p.1 - top)) } else { e });
                    hand.moment(job, size, [m.x as f32 - left, m.y as f32 - top], end, dt)
                }
            };
            let Some(mut c) = c.filter(|_| !next) else { break };
            let aim = AIM.lock().unwrap().filter(|_| win::shift()).map(|[x, y, w, h]| [x - left, y - top, w, h]); // looked at every frame, so it comes and goes with the key
            if let Some(to) = aim {
                if on < 0.01 {
                    zone = [c.drop[0] - 40.0, c.drop[1] - 40.0, 80.0, 80.0]; // grows out of the drop
                }
                let k = 1.0 - (-dt * 17.0).exp();
                (0..4).for_each(|i| zone[i] += (to[i] - zone[i]) * k);
            }
            on += (aim.is_some() as u8 as f32 - on) * (1.0 - (-dt * 14.0).exp());
            (c.zone, c.shown) = (zone, on);
            let under = watch.newest(&self.gpu)?;
            c.seen = under.is_some() as u8 as f32;
            unsafe {
                self.gpu.draw(&self.swap.GetBuffer(0)?, &c, c.size, &under, &art)?;
                self.swap.Present(1, DXGI_PRESENT(0)).ok()?;
                if !shown {
                    SetWindowPos(self.hwnd, Some(HWND_TOPMOST), a.left, a.top, w, h, SWP_NOACTIVATE | SWP_SHOWWINDOW)?;
                    shown = true;
                }
            }
            frames.push(t);
            pump();
        }
        unsafe { _ = ShowWindow(self.hwnd, SW_HIDE) };
        Ok(frames)
    }
}

fn thread() {
    unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
    pump(); // from here on this thread can get messages
    let (mut stage, mut used) = (None::<Stage>, Instant::now());
    loop {
        let job = {
            let mut w = WORK.lock().unwrap();
            w.thread = unsafe { GetCurrentThreadId() };
            if w.job.is_none() && used.elapsed() > Duration::from_secs(UNLOAD) {
                (w.running, w.thread) = (false, 0);
                break;
            }
            w.job.take()
        };
        // the screen the job is on; without a job the one that was used last, or ours
        let area = match (&job, &stage) {
            (Some(j), _) => win::monitor_at((j.from.0 as i32, j.from.1 as i32)).area,
            (None, Some(s)) => s.area,
            _ => win::ours().area,
        };
        if stage.as_ref().is_some_and(|s| s.area != area) {
            stage = None;
        }
        let done = match &stage {
            None => Stage::new(area).map(|s| stage = Some(s)),
            Some(_) => Ok(()),
        };
        let done = done.and_then(|_| job.as_ref().map_or(Ok(()), |j| {
            used = Instant::now();
            stage.as_ref().unwrap().play(j).map(|_| ())
        }));
        if let Err(e) = done {
            win::note(&format!("droplet: {e}")); // the app still opens, just without the show
            stage = None;
            let mut w = WORK.lock().unwrap();
            (w.running, w.thread, w.job) = (false, 0, None);
            break;
        }
        if WORK.lock().unwrap().job.is_none() {
            unsafe { MsgWaitForMultipleObjects(None, false, 1000, QS_ALLINPUT) };
        }
        pump();
    }
    drop(stage);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> Job {
        let mut icon = Image::new(96, 96);
        icon.fill(crate::glass::Rect { x: 4.0, y: 4.0, w: 88.0, h: 88.0 }, 22.0, [217, 119, 87, 255]);
        icon.fill(crate::glass::Rect { x: 30.0, y: 30.0, w: 36.0, h: 36.0 }, 18.0, [255, 255, 255, 255]);
        Job { icon, from: (1000.0, 1540.0), half: 27.0, scale: 1.5, held: false, tap: false }
    }

    #[test]
    fn flies_from_the_icon_into_the_middle() {
        let (j, size) = (job(), (2560.0, 1600.0));
        let near = |a: [f32; 2], b: (f32, f32)| (a[0] - b.0).abs() < 1.0 && (a[1] - b.1).abs() < 1.0;
        let first = moment(&j, size, 0.0).unwrap();
        assert!(near(first.drop, j.from) && first.icon == j.half && first.power == 0.0);
        assert!(near(moment(&j, size, FLY).unwrap().drop, (1280.0, 800.0)));
        let top = (0..100).map(|i| moment(&j, size, FLY * i as f32 / 100.0).unwrap().drop[1]).fold(f32::MAX, f32::min);
        assert!((top - (800.0 - 135.0)).abs() < 3.0, "{top}"); // 90 DIP above the middle
        assert!(moment(&j, size, FLY + WAVES).is_none());
        // the wave of Alt+Tab has no drop, is weaker, and over sooner
        let tap = Job { tap: true, ..job() };
        let c = moment(&tap, size, 0.2).unwrap();
        assert!(c.fade == 0.0 && c.power > 0.1 && c.power < 0.42 && c.front > 500.0 && moment(&tap, size, TAP).is_none());
        // from above as well, should the dock ever be there
        let up = Job { from: (0.0, 10.0), ..job() };
        assert!((0..=100).all(|i| moment(&up, size, FLY * i as f32 / 100.0).unwrap().drop[1].is_finite()));
    }

    #[test]
    fn a_held_drop_follows_the_mouse_and_ends_where_it_should() {
        let (j, size, dt) = (Job { held: true, ..job() }, (2560.0, 1600.0), 0.006);
        let near = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) < 2.0;
        for end in [End::Fall, End::Home((500.0, 1500.0))] {
            let mut hand = Hand::new(&j);
            let first = hand.moment(&j, size, [300.0, 200.0], None, 0.0).unwrap();
            assert!(near(first.drop, [1000.0, 1540.0]) && first.icon == j.half);
            let mut most = 1f32;
            for _ in 0..200 {
                let c = hand.moment(&j, size, [300.0, 200.0], None, dt).unwrap();
                most = most.max(c.stretch);
            }
            let c = hand.moment(&j, size, [300.0, 200.0], Some(end), dt).unwrap();
            assert!(near(c.drop, [300.0, 200.0]) && most > 1.2 && (c.stretch - 1.0).abs() < 0.02 && (c.icon - 45.0).abs() < 0.5);
            let (mut end_at, mut n) = (c, 0);
            while let Some(c) = hand.moment(&j, size, [0.0, 0.0], Some(end), dt) {
                (end_at, n) = (c, n + 1);
                assert!(n < 1000);
            }
            match end {
                End::Fall => assert!(near(end_at.middle, [300.0, 200.0]) && end_at.front > 2500.0),
                End::Home(_) => assert!(near(end_at.drop, [500.0, 1500.0]) && (end_at.icon - j.half).abs() < 0.1 && end_at.power == 0.0),
            }
        }
    }

    /// Draws a few moments off screen into the file named by DROPLET, over a picture named by SCREEN (raw, 2560x1600).
    #[test]
    #[ignore]
    fn pictures() {
        let (Ok(out), Ok(screen)) = (std::env::var("DROPLET"), std::env::var("SCREEN")) else { return };
        let (w, h) = (2560, 1600);
        let bytes = std::fs::read(screen).unwrap();
        let screen = Image { w, h, px: bytes.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()) | 0xFF000000).collect() };
        let (gpu, j) = (Gpu::new(include_str!("droplet.hlsl"), size_of::<Constants>()).unwrap(), job());
        let (under, art) = (gpu.upload(&screen).unwrap(), gpu.upload(&j.icon).unwrap());
        let mut all = vec![];
        for t in [0.12, 0.30, FLY + 0.04, FLY + 0.16, FLY + 0.32, FLY + 0.55] {
            let mut c = moment(&j, (w as f32, h as f32), t).unwrap();
            c.seen = 1.0;
            if t < FLY {
                (c.zone, c.shown) = ([1280.0, 0.0, 1280.0, 740.0], 1.0);
            }
            for (o, b) in gpu.picture(&c, c.size, &under, &art).px.iter().zip(&screen.px) {
                let mix = |s: u32| ((o >> s & 255) + (b >> s & 255) * (255 - (o >> 24)) / 255).min(255) << s;
                all.extend((0xFF000000 | mix(0) | mix(8) | mix(16)).to_le_bytes());
            }
        }
        std::fs::write(out, all).unwrap();
    }

    /// Plays it once on the screen and tells how smooth it was.
    #[test]
    #[ignore]
    fn on_screen() {
        unsafe {
            _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        }
        let from = Instant::now();
        let stage = Stage::new(win::ours().area).unwrap();
        println!("ready after {} ms", from.elapsed().as_millis());
        let f = stage.play(&job()).unwrap();
        let mut gaps: Vec<f32> = f.windows(2).map(|p| (p[1] - p[0]) * 1000.0).collect();
        gaps.sort_by(f32::total_cmp);
        println!("{} frames, middle gap {:.2} ms, 95% below {:.2} ms, longest {:.2} ms", f.len(), gaps[gaps.len() / 2], gaps[gaps.len() * 95 / 100], gaps.last().unwrap());
    }
}
