//! The glass of the settings window: the same as the live glass of the dock (lens.rs), but drawn into the window itself together
//! with everything on it. So the text never lags behind the glass, and Windows can move, snap and shrink it like any other window.
use crate::glass::{Image, Look};
use crate::lens::{self, Constants, Kit, PIECES, Piece, Target};
use crate::win;
use std::time::SystemTime;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::{Common::*, *};
use windows::Win32::System::Com::*;
use windows::core::{Interface, Result};

const STEP: i32 = 256;
const SHRINK: i32 = 2; // what is behind is blurred anyway, so half the size is enough and four times as fast

/// How the glass should look right now. Everything in pixels.
pub struct Shape<'a> {
    pub at: (i32, i32), // of the window on the screen
    pub size: (i32, i32),
    pub pad: f32, // room for the shadow
    pub radius: f32,
    pub scale: f32,
    pub look: Look,
    pub sigma: f32,
    pub tone: [f32; 4], // colour against the text, and how much of it
    pub cap: f32,       // see lens.hlsl
    pub pieces: &'a [Piece],
}

struct Canvas {
    size: (i32, i32), // at least that of the window
    scene: Target,
    blur: [Target; 2],
    front: Target, // what is on the glass
}

pub struct Pane {
    kit: Kit,
    walls: Vec<(RECT, Target)>, // of every screen
    stamp: Option<SystemTime>,
    canvas: Option<Canvas>,
    screen: Option<(IDXGISwapChain1, (i32, i32), IDCompositionTarget, IDCompositionVisual)>,
    behind: Vec<(isize, RECT)>,
}

type Walls = (Vec<(RECT, Image)>, Option<SystemTime>);

/// The wallpaper of every screen, as large as the blurred picture needs it.
pub fn wallpaper() -> Walls {
    (win::monitors().into_iter().map(|m| (m.area, win::wallpaper(m.area, SHRINK, m.size().1 / SHRINK))).collect(), win::wallpaper_stamp())
}

/// Colours in place of the real wallpapers, for pictures that others will see.
#[cfg(test)]
pub fn sky() -> Walls {
    let (w, h) = (2560, 1600);
    let mut i = Image::new(w / SHRINK, h / SHRINK);
    let wide = i.w;
    for (n, p) in i.px.iter_mut().enumerate() {
        let (x, y) = ((n as i32 % wide * SHRINK) as f32 / w as f32, (n as i32 / wide * SHRINK) as f32 / h as f32);
        let wave = |a: f32, b: f32, c: f32| ((x * a + y * b + c).sin() * 0.5 + 0.5) * 0.9;
        let (a, b) = (wave(5.0, 3.0, 0.4), wave(-3.0, 7.0, 2.0));
        let [r, g, b] = [30.0 + 190.0 * a * b, 60.0 + 90.0 * (1.0 - a), 130.0 + 115.0 * b].map(|c| c as u32);
        *p = 0xFF000000 | r << 16 | g << 8 | b;
    }
    (vec![(windows::Win32::Foundation::RECT { left: 0, top: 0, right: w, bottom: h }, i)], None)
}

impl Pane {
    pub fn new(arrived: fn(), walls: Walls) -> Result<Self> {
        Self::with(Self::kit(arrived)?, walls)
    }

    fn kit(arrived: fn()) -> Result<Kit> {
        Kit::new(lens::FAST, arrived)
    }

    /// Starts to load the graphics driver and the wallpaper beside each other, which takes a quarter of a second. What this
    /// gives back waits for both.
    pub fn begin(arrived: fn()) -> impl FnOnce() -> Result<Self> {
        struct Carry(Result<Kit>);
        unsafe impl Send for Carry {} // Direct3D 11 and DirectComposition devices may be used from any thread, by one at a time
        let com = || unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        let kit = std::thread::spawn(move || { com(); Carry(Self::kit(arrived)) });
        let wall = std::thread::spawn(move || { com(); wallpaper() });
        move || Self::with(kit.join().expect("graphics").0?, wall.join().expect("wallpaper"))
    }

    fn with(kit: Kit, (walls, stamp): Walls) -> Result<Self> {
        let walls = Self::load(&kit, walls)?;
        Ok(Pane { kit, walls, stamp, canvas: None, screen: None, behind: vec![] })
    }

    fn load(kit: &Kit, walls: Vec<(RECT, Image)>) -> Result<Vec<(RECT, Target)>> {
        walls.into_iter().map(|(r, i)| Ok((r, kit.texture(i.w, i.h, 1, Some(&i))?))).collect()
    }

    /// True if there is a new wallpaper or another screen.
    pub fn new_wallpaper(&mut self) -> bool {
        if win::wallpaper_stamp() == self.stamp && win::monitors().iter().map(|m| m.area).eq(self.walls.iter().map(|w| w.0)) {
            return false;
        }
        let (walls, stamp) = wallpaper();
        self.stamp = stamp;
        Self::load(&self.kit, walls).map(|w| self.walls = w).is_ok()
    }

    /// Looks which windows are behind. Tells whether something else can be seen there, and whether a window has moved.
    pub fn look_behind(&mut self, hwnd: HWND, area: RECT, hidden: bool, active: bool) -> Result<(bool, bool)> {
        self.kit.pace(if active { lens::FAST } else { lens::EASY });
        let now = if hidden { vec![] } else { lens::behind(hwnd, area, true) };
        self.kit.follow(&now.iter().map(|n| n.0).collect::<Vec<_>>(), hidden)?;
        // a window that has only just come in shows once there is a picture of it; until then the others go on
        if now.iter().any(|(h, _)| !self.kit.ready(h)) {
            return Ok((self.behind.iter().all(|(h, _)| self.kit.ready(h)) && self.kit.fresh(&self.behind, area), false));
        }
        let fresh = self.kit.fresh(&now, area);
        let moved = now != self.behind;
        self.behind = now;
        Ok((fresh || moved, moved))
    }

    /// Under other windows: the last picture stays, but what now lies on top, perhaps a game, must not be captured any longer.
    pub fn rest(&mut self, hwnd: HWND, area: RECT) {
        self.kit.pace(lens::EASY);
        self.kit.keep(&lens::behind(hwnd, area, true));
    }

    fn fit(&mut self, (w, h): (i32, i32)) -> Result<bool> {
        // somewhat larger than the window, so that not every step of pulling at its edge needs new ones
        if self.canvas.as_ref().is_some_and(|c| (w..w + 2 * STEP).contains(&c.size.0) && (h..h + 2 * STEP).contains(&c.size.1)) {
            return Ok(false);
        }
        let (w, h, k) = ((w + STEP - 1) / STEP * STEP, (h + STEP - 1) / STEP * STEP, &self.kit);
        self.canvas = None;
        unsafe {
            k.ctx.PSSetShaderResources(0, Some(&[None]));
            k.ctx.Flush(); // only now the memory of the old ones is given back
        }
        let small = || k.texture((w / SHRINK).max(1), (h / SHRINK).max(1), 1, None);
        self.canvas = Some(Canvas { size: (w, h), scene: small()?, blur: [small()?, small()?], front: k.texture(w, h, 1, None)? });
        Ok(true)
    }

    /// Draws into a texture at least as large as the window. `front` is what lies on the glass, if that has changed.
    fn draw(&mut self, to: &ID3D11Texture2D, s: &Shape, front: Option<&Image>) -> Result<()> {
        let (kit, cv) = (&self.kit, self.canvas.as_ref().unwrap());
        let size = [cv.size.0 as f32, cv.size.1 as f32];
        let half = size.map(|v| v / SHRINK as f32);
        let mut c = Constants { size: half, shrink: SHRINK as f32, sigma: s.sigma / SHRINK as f32, ..Default::default() };
        unsafe {
            if let Some(f) = front {
                let pad = s.pad as u32;
                kit.ctx.ClearRenderTargetView(cv.front.rtv.as_ref().unwrap(), &[0.0; 4]);
                let to = D3D11_BOX { left: pad, top: pad, front: 0, right: pad + f.w as u32, bottom: pad + f.h as u32, back: 1 };
                kit.ctx.UpdateSubresource(&cv.front.tex, 0, Some(&to), f.px.as_ptr() as _, f.w as u32 * 4, 0);
            }
            // for what reaches beyond every screen
            kit.ctx.ClearRenderTargetView(cv.scene.rtv.as_ref().unwrap(), &[0.5, 0.5, 0.5, 1.0]);
        }
        for (r, wall) in &self.walls {
            (c.origin, c.content) = ([(r.left - s.at.0) as f32, (r.top - s.at.1) as f32], [(r.right - r.left) as f32, (r.bottom - r.top) as f32]);
            kit.pass(0, &wall.srv, &cv.scene.rtv, &c);
        }
        kit.windows(&self.behind, s.at, &cv.scene, &mut c);
        kit.soften(&cv.scene, &cv.blur, &mut c);
        let mut c = Constants {
            rect: [s.pad, s.pad, s.size.0 as f32 - 2.0 * s.pad, s.size.1 as f32 - 2.0 * s.pad], size, scale: s.scale, radius: s.radius, bend: s.look.bend, tint: s.look.tint,
            tone: s.tone, cap: s.cap, hue: [s.look.hue[0], s.look.hue[1], s.look.hue[2], s.look.glow], content: size,
            count: s.pieces.len().min(PIECES) as f32, ..Default::default()
        };
        // the shader takes the first one it finds, and the last one drawn lies on top
        c.piece.iter_mut().zip(s.pieces.iter().rev()).for_each(|(to, from)| *to = *from);
        unsafe {
            let mut rtv = None;
            kit.dev.CreateRenderTargetView(to, None, Some(&mut rtv))?;
            kit.ctx.ClearRenderTargetView(rtv.as_ref().unwrap(), &[0.0; 4]); // what lies beyond a window that grows
            kit.pass(2, &cv.blur[1].srv, &rtv, &c);
            kit.pass(0, &cv.front.srv, &rtv, &c);
            kit.ctx.OMSetRenderTargets(None, None);
        }
        Ok(())
    }

    pub fn present(&mut self, hwnd: HWND, s: &Shape, front: &Image, changed: bool) -> Result<()> {
        let new = self.fit(s.size)?;
        if self.screen.as_ref().is_none_or(|b| b.1.0 < s.size.0 || b.1.1 < s.size.1) {
            // as large as the screen from the start, so that pulling at the edge of the window needs no new one
            let (w, h) = win::monitors().iter().map(|m| m.size()).fold(s.size, |a, b| (a.0.max(b.0), a.1.max(b.1)));
            self.screen = None; // a window can only have one
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w as u32, Height: h as u32, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT, BufferCount: 2, Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD, AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED, ..Default::default()
            };
            unsafe {
                let factory: IDXGIFactory2 = self.kit.dev.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
                let swap = factory.CreateSwapChainForComposition(&self.kit.dev, &desc, None)?;
                let target = self.kit.comp.CreateTargetForHwnd(hwnd, true)?;
                let visual = self.kit.comp.CreateVisual()?;
                visual.SetContent(&swap)?;
                target.SetRoot(&visual)?;
                self.kit.comp.Commit()?;
                self.screen = Some((swap, (w, h), target, visual));
            }
        }
        let swap = self.screen.as_ref().unwrap().0.clone();
        unsafe {
            self.draw(&swap.GetBuffer(0)?, s, (changed || new).then_some(front))?;
            swap.Present(0, DXGI_PRESENT(0)).ok()
        }
    }

    /// The window drawn off screen, over the wallpaper.
    #[cfg(test)]
    pub fn picture(&mut self, s: &Shape, front: &Image) -> Image {
        self.fit(s.size).unwrap();
        let (w, h) = s.size;
        let mut desc = D3D11_TEXTURE2D_DESC { Width: w as u32, Height: h as u32, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32, ..Default::default() };
        let mut img = Image::new(w, h);
        unsafe {
            let (mut to, mut back) = (None, None);
            self.kit.dev.CreateTexture2D(&desc, None, Some(&mut to)).unwrap();
            (desc.Usage, desc.BindFlags, desc.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, D3D11_CPU_ACCESS_READ.0 as u32);
            self.kit.dev.CreateTexture2D(&desc, None, Some(&mut back)).unwrap();
            let (to, back) = (to.unwrap(), back.unwrap());
            self.draw(&to, s, Some(front)).unwrap();
            self.kit.ctx.CopyResource(&back, &to);
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.kit.ctx.Map(&back, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
            for (y, row) in img.px.chunks_mut(w as usize).enumerate() {
                row.copy_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize) as *const u32, w as usize));
            }
            self.kit.ctx.Unmap(&back, 0);
        }
        img
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What opening the window waits for.
    #[test]
    #[ignore]
    fn costs() {
        let time = |name: &str, f: &mut dyn FnMut()| { let t = std::time::Instant::now(); f(); println!("{name}: {:?}", t.elapsed()) };
        unsafe { _ = CoInitializeEx(None, COINIT_MULTITHREADED) };
        time("wallpaper", &mut || _ = wallpaper());
        time("graphics card and shaders", &mut || _ = Kit::new(0, || {}));
        time("the same again", &mut || _ = Kit::new(0, || {}));
    }
}
