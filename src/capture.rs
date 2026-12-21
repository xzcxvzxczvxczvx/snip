//! Screen capture via DXGI Desktop Duplication (GPU-side, zero-copy).
//!
//! We create a D3D11 device, grab the chosen monitor's output duplication, and
//! each `next_frame()` acquires the latest desktop surface, copies it into a
//! reusable GPU texture (the acquired surface is only valid until ReleaseFrame),
//! and hands that texture to the encoder. No CPU readback — the texture stays on
//! the GPU all the way to Media Foundation.
//!
//! Window mode (cropping to one app) is a later refinement; for now Window falls
//! back to duplicating the monitor the game is on (index 0).

use crate::config::CaptureTarget;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_BIND_RENDER_TARGET, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_NOT_CURRENTLY_AVAILABLE,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, DXGI_OUTPUT_DESC,
};

pub struct Frame {
    pub texture: ID3D11Texture2D, // BGRA desktop image on the GPU
    pub pts_100ns: i64,
}

pub trait Capturer {
    fn next_frame(&mut self) -> Option<Frame>;
    /// The D3D11 device — the encoder shares it for Media Foundation interop.
    fn device(&self) -> ID3D11Device;
    fn dimensions(&self) -> (u32, u32);
}

struct DuplCapturer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dupl: IDXGIOutputDuplication,
    copy_tex: Option<ID3D11Texture2D>,
    width: u32,
    height: u32,
    fps: u32,
    frame_index: i64,
}

pub fn start(target: &CaptureTarget, fps: u32) -> windows::core::Result<Box<dyn Capturer>> {
    let output_idx = match target {
        CaptureTarget::Monitor(i) => *i,
        CaptureTarget::Window(_) => 0, // TODO: locate the window's monitor / crop
    };
    Ok(Box::new(DuplCapturer::new(output_idx, fps)?))
}

impl DuplCapturer {
    fn new(output_idx: u32, fps: u32) -> windows::core::Result<Self> {
        unsafe {
            // Enumerate every adapter + output so hybrid-GPU laptops pick the
            // adapter that actually owns the target monitor. Flatten outputs to
            // a global index and remember the owning adapter.
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            let mut flat: Vec<(IDXGIAdapter1, IDXGIOutput)> = Vec::new();
            let mut ai = 0u32;
            while let Ok(adapter) = factory.EnumAdapters1(ai) {
                let adesc = adapter.GetDesc1()?;
                let aname = String::from_utf16_lossy(&adesc.Description)
                    .trim_end_matches('\0').to_string();
                let mut oi = 0u32;
                let mut outs = 0u32;
                while let Ok(output) = adapter.EnumOutputs(oi) {
                    let od: DXGI_OUTPUT_DESC = output.GetDesc()?;
                    let name = String::from_utf16_lossy(&od.DeviceName);
                    let r = od.DesktopCoordinates;
                    crate::logln!("[capture] adapter[{ai}] \"{aname}\" output[{oi}] {} {}x{} attached={}",
                        name.trim_end_matches('\0'),
                        r.right - r.left, r.bottom - r.top, od.AttachedToDesktop.as_bool());
                    flat.push((adapter.clone(), output));
                    oi += 1; outs += 1;
                }
                if outs == 0 { eprintln!("[capture] adapter[{ai}] \"{aname}\" has no outputs"); }
                ai += 1;
            }
            crate::logln!("[capture] {} total output(s); using global index {output_idx}", flat.len());
            if flat.is_empty() {
                crate::logln!("[capture] no outputs found (headless/no desktop?)");
                return Err(windows::core::Error::from(DXGI_ERROR_NOT_CURRENTLY_AVAILABLE));
            }
            let (adapter, output) = &flat[output_idx.min(flat.len() as u32 - 1) as usize];

            // D3D11 device ON THAT ADAPTER (driver type must be UNKNOWN when an
            // adapter is supplied), BGRA for MF/D2D interop.
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            D3D11CreateDevice(
                adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device = device.unwrap();
            let context = context.unwrap();

            // Duplicate, retrying NOT_CURRENTLY_AVAILABLE (transient after
            // session/mode changes; persistent if launched without desktop access).
            let output1: IDXGIOutput1 = output.cast()?;
            let mut dupl: Option<IDXGIOutputDuplication> = None;
            for attempt in 0..20 {
                match output1.DuplicateOutput(&device) {
                    Ok(d) => { dupl = Some(d); break; }
                    Err(e) if e.code() == DXGI_ERROR_NOT_CURRENTLY_AVAILABLE => {
                        crate::logln!("[capture] DuplicateOutput not available (attempt {}), retrying...", attempt + 1);
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                    Err(e) => { eprintln!("[capture] DuplicateOutput failed: {e:?}"); return Err(e); }
                }
            }
            let dupl = match dupl {
                Some(d) => d,
                None => {
                    crate::logln!("[capture] DuplicateOutput unavailable after retries — \
                               almost certainly no desktop access (process not in the interactive session).");
                    return Err(windows::core::Error::from(DXGI_ERROR_NOT_CURRENTLY_AVAILABLE));
                }
            };
            crate::logln!("[capture] duplication started");

            let odesc: DXGI_OUTPUT_DESC = output.GetDesc()?;
            let r = odesc.DesktopCoordinates;
            let width = (r.right - r.left) as u32;
            let height = (r.bottom - r.top) as u32;

            Ok(DuplCapturer {
                device, context, dupl,
                copy_tex: None,
                width, height, fps,
                frame_index: 0,
            })
        }
    }

    /// Lazily create the reusable destination texture matching the source desc.
    unsafe fn ensure_copy_tex(&mut self, src: &ID3D11Texture2D) -> ID3D11Texture2D {
        if let Some(t) = &self.copy_tex {
            return t.clone();
        }
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        src.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_DEFAULT;
        desc.BindFlags = D3D11_BIND_RENDER_TARGET.0 as u32;
        desc.CPUAccessFlags = 0;
        desc.MiscFlags = 0;
        let mut tex: Option<ID3D11Texture2D> = None;
        self.device.CreateTexture2D(&desc, None, Some(&mut tex)).ok();
        let tex = tex.expect("CreateTexture2D failed");
        self.copy_tex = Some(tex.clone());
        tex
    }
}

impl Capturer for DuplCapturer {
    fn next_frame(&mut self) -> Option<Frame> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            match self.dupl.AcquireNextFrame(16, &mut info, &mut resource) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return None, // no new frame
                Err(_) => return None,
            }
            let result = (|| {
                let src: ID3D11Texture2D = resource.as_ref()?.cast().ok()?;
                let dst = self.ensure_copy_tex(&src);
                self.context.CopyResource(&dst, &src);
                let pts = self.frame_index * 10_000_000 / self.fps as i64;
                self.frame_index += 1;
                Some(Frame { texture: dst, pts_100ns: pts })
            })();
            let _ = self.dupl.ReleaseFrame();
            result
        }
    }

    fn device(&self) -> ID3D11Device { self.device.clone() }
    fn dimensions(&self) -> (u32, u32) { (self.width, self.height) }
}
