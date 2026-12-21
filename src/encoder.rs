//! Hardware H.264 encoding via Media Foundation.
//!
//! We ask Media Foundation for a *hardware* H.264 encoder MFT. The OS resolves
//! that to NVENC (NVIDIA) / AMF (AMD) / QuickSync (Intel) — one code path, every
//! GPU. The encoder is bound to the same D3D11 device the capturer uses (via an
//! IMFDXGIDeviceManager) so GPU textures feed it without a CPU round-trip.
//!
//! This file is being built in increments:
//!   [x] MF startup + DXGI device manager + locate & configure the HW encoder
//!   [ ] feed frames (BGRA->NV12) and pull compressed samples into the ring
//!
//! Encoded samples are pushed into the RingBuffer by `encode()`.

use crate::capture::Frame;
use crate::ringbuffer::Sample;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIDeviceManager, IMFMediaType, IMFTransform, MFCreateDXGIDeviceManager,
    MFCreateMediaType, MFStartup, MFTEnumEx, MFMediaType_Video, MFVideoFormat_H264,
    MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFSTARTUP_FULL,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_REGISTER_TYPE_INFO, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_SUBTYPE, MF_VERSION,
};

pub struct Encoder {
    mft: IMFTransform,
    width: u32,
    height: u32,
    fps: u32,
    #[allow(dead_code)]
    device_manager: IMFDXGIDeviceManager,
}

impl Encoder {
    pub fn new(device: &ID3D11Device, width: u32, height: u32, fps: u32, bitrate_mbps: u32) -> Self {
        unsafe { Self::create(device, width, height, fps, bitrate_mbps) }
            .expect("failed to create Media Foundation H.264 encoder")
    }

    unsafe fn create(
        device: &ID3D11Device,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_mbps: u32,
    ) -> windows::core::Result<Self> {
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

        // DXGI device manager wrapping the capturer's D3D11 device.
        let mut reset_token = 0u32;
        let mut dm: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut reset_token, &mut dm)?;
        let device_manager = dm.unwrap();
        device_manager.ResetDevice(device, reset_token)?;

        // Find a hardware H.264 encoder MFT (output = H.264).
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut activates: *mut Option<windows::Win32::Media::MediaFoundation::IMFActivate> =
            std::ptr::null_mut();
        let mut count = 0u32;
        MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&out_info),
            &mut activates,
            &mut count,
        )?;
        if count == 0 {
            return Err(windows::core::Error::from_win32());
        }
        let activates = std::slice::from_raw_parts(activates, count as usize);
        let activate = activates[0].as_ref().unwrap();
        let mft: IMFTransform = activate.ActivateObject()?;

        // Bind the encoder to our D3D11 device for GPU-resident input.
        mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, std::mem::transmute_copy(&device_manager))?;

        // Output media type: H.264 at the requested bitrate.
        let out_type: IMFMediaType = MFCreateMediaType()?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_mbps * 1_000_000)?;
        out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
        out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mft.SetOutputType(0, &out_type, 0)?;

        // Input media type: NV12 (what HW encoders accept). The BGRA->NV12
        // conversion of captured frames is the next increment.
        let in_type: IMFMediaType = MFCreateMediaType()?;
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
        in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        mft.SetInputType(0, &in_type, 0)?;

        Ok(Encoder { mft, width, height, fps, device_manager })
    }

    pub fn encode(&mut self, _frame: Frame) -> Vec<Sample> {
        // TODO: BGRA->NV12 convert, ProcessInput(texture), drain ProcessOutput
        // into Samples. Returns nothing until that increment lands.
        let _ = (&self.mft, self.width, self.height, self.fps);
        Vec::new()
    }
}

/// Pack two u32s into the hi/lo halves of a u64 (MF's FRAME_SIZE/RATE encoding).
fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}
