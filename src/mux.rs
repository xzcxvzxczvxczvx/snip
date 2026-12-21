//! Writing encoded video to an .mp4.
//!
//! `encode_test` is a headless proof that hardware H.264 encoding works on this
//! machine: it drives an IMFSinkWriter (which internally uses the GPU encoder
//! MFT — NVENC/AMF/QSV) with synthetic NV12 frames and produces a real .mp4.
//! No desktop required, so it runs fine over SSH.
//!
//! `save` (remux a RingBuffer snapshot) is still a stub.

use crate::audio::AudioFormat;
use crate::ringbuffer::Sample;
use std::path::{Path, PathBuf};
use windows::core::{Interface, HSTRING, PCWSTR};
use windows::Win32::Foundation::{FALSE, HMODULE};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFDXGIDeviceManager, IMFMediaType, IMFSample, IMFSinkWriter, IMFSourceReader,
    MFCreateAttributes, MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFCreateSourceReaderFromURL,
    MFStartup, MFMediaType_Video, MFVideoFormat_ARGB32, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFSTARTUP_FULL, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE,
    MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SINK_WRITER_D3D_MANAGER,
    MF_SOURCE_READERF_ENDOFSTREAM, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_VERSION,
    MFMediaType_Audio, MFAudioFormat_AAC, MFAudioFormat_Float, MFAudioFormat_PCM,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
};

fn pack(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

/// Headless: encode `frames` synthetic NV12 frames to `out` via the GPU H.264
/// encoder. Returns the output file size in bytes.
pub fn encode_test(
    out: &Path,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_mbps: u32,
    frames: u32,
) -> windows::core::Result<u64> {
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

        let url = HSTRING::from(out.to_string_lossy().to_string());
        let writer: IMFSinkWriter = MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, None)?;

        // Output: H.264 at the requested bitrate.
        let out_type: IMFMediaType = MFCreateMediaType()?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_mbps * 1_000_000)?;
        out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
        out_type.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        let stream = writer.AddStream(&out_type)?;

        // Input: raw NV12 frames we'll feed.
        let in_type: IMFMediaType = MFCreateMediaType()?;
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
        in_type.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        writer.SetInputMediaType(stream, &in_type, None)?;

        writer.BeginWriting()?;

        let y_size = (width * height) as usize;
        let nv12_size = y_size + y_size / 2;
        let dur = 10_000_000i64 / fps as i64;

        for f in 0..frames {
            let buf = MFCreateMemoryBuffer(nv12_size as u32)?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut ptr, None, None)?;
            let slice = std::slice::from_raw_parts_mut(ptr, nv12_size);
            // Y plane: an animated diagonal gradient so frames actually differ.
            for y in 0..height {
                for x in 0..width {
                    slice[(y * width + x) as usize] = (x + y + f * 6) as u8;
                }
            }
            // UV plane: neutral gray.
            for b in slice.iter_mut().skip(y_size) { *b = 128; }
            buf.Unlock()?;
            buf.SetCurrentLength(nv12_size as u32)?;

            let sample = MFCreateSample()?;
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(f as i64 * dur)?;
            sample.SetSampleDuration(dur)?;
            writer.WriteSample(stream, &sample)?;
        }

        writer.Finalize()?;
    }
    Ok(std::fs::metadata(out).map(|m| m.len()).unwrap_or(0))
}

/// Open a GPU-backed SinkWriter that takes BGRA textures and writes H.264 mp4 to
/// `out`. `dm` is the IMFDXGIDeviceManager wrapping the capture device. Returns
/// (writer, video stream index). Used per-segment by the recorder.
pub fn open_segment_writer(
    out: &Path,
    dm: &IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_mbps: u32,
) -> windows::core::Result<(IMFSinkWriter, u32)> {
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.unwrap();
        attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, dm)?;
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;

        let url = HSTRING::from(out.to_string_lossy().to_string());
        let writer: IMFSinkWriter = MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, &attrs)?;

        let out_type: IMFMediaType = MFCreateMediaType()?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_mbps * 1_000_000)?;
        out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
        out_type.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        let stream = writer.AddStream(&out_type)?;

        let in_type: IMFMediaType = MFCreateMediaType()?;
        in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_ARGB32)?;
        in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
        in_type.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        writer.SetInputMediaType(stream, &in_type, None)?;

        writer.BeginWriting()?;
        Ok((writer, stream))
    }
}

/// Like `open_segment_writer` but also adds an AAC audio stream fed by `af`
/// (the WASAPI capture format). Returns (writer, video stream, audio stream).
pub fn open_segment_writer_av(
    out: &Path,
    dm: &IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_mbps: u32,
    af: &AudioFormat,
) -> windows::core::Result<(IMFSinkWriter, u32, u32)> {
    unsafe {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 2)?;
        let attrs = attrs.unwrap();
        attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, dm)?;
        attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;

        let url = HSTRING::from(out.to_string_lossy().to_string());
        let writer: IMFSinkWriter = MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, &attrs)?;

        // Video stream
        let out_v: IMFMediaType = MFCreateMediaType()?;
        out_v.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_v.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
        out_v.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_mbps * 1_000_000)?;
        out_v.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
        out_v.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        out_v.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        let v_stream = writer.AddStream(&out_v)?;
        let in_v: IMFMediaType = MFCreateMediaType()?;
        in_v.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        in_v.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_ARGB32)?;
        in_v.SetUINT64(&MF_MT_FRAME_SIZE, pack(width, height))?;
        in_v.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        in_v.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        writer.SetInputMediaType(v_stream, &in_v, None)?;

        // Audio stream: AAC out, captured PCM/float in (SinkWriter resamples).
        let out_a: IMFMediaType = MFCreateMediaType()?;
        out_a.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        out_a.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
        out_a.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        out_a.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, af.sample_rate)?;
        out_a.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, af.channels as u32)?;
        out_a.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16000)?; // ~128 kbps
        let a_stream = writer.AddStream(&out_a)?;
        let in_a: IMFMediaType = MFCreateMediaType()?;
        in_a.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        in_a.SetGUID(&MF_MT_SUBTYPE, if af.is_float { &MFAudioFormat_Float } else { &MFAudioFormat_PCM })?;
        in_a.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, af.sample_rate)?;
        in_a.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, af.channels as u32)?;
        in_a.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, af.bits as u32)?;
        in_a.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, af.block_align as u32)?;
        in_a.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, af.sample_rate * af.block_align as u32)?;
        writer.SetInputMediaType(a_stream, &in_a, None)?;

        writer.BeginWriting()?;
        Ok((writer, v_stream, a_stream))
    }
}

/// Write a PCM audio chunk as a sample.
pub fn write_audio_sample(
    writer: &IMFSinkWriter,
    stream: u32,
    pcm: &[u8],
    time_100ns: i64,
    dur_100ns: i64,
) -> windows::core::Result<()> {
    unsafe {
        let buffer = MFCreateMemoryBuffer(pcm.len() as u32)?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        buffer.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(pcm.as_ptr(), ptr, pcm.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(pcm.len() as u32)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time_100ns)?;
        sample.SetSampleDuration(dur_100ns)?;
        writer.WriteSample(stream, &sample)?;
        Ok(())
    }
}

/// Write one BGRA texture as a sample to `writer`/`stream` at `time`/`dur` (100ns).
pub fn write_texture_sample(
    writer: &IMFSinkWriter,
    stream: u32,
    tex: &ID3D11Texture2D,
    time_100ns: i64,
    dur_100ns: i64,
) -> windows::core::Result<()> {
    unsafe {
        let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, FALSE)?;
        let max = buffer.GetMaxLength()?;
        buffer.SetCurrentLength(max)?;
        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        sample.SetSampleTime(time_100ns)?;
        sample.SetSampleDuration(dur_100ns)?;
        writer.WriteSample(stream, &sample)?;
        Ok(())
    }
}

/// Headless: encode `frames` synthetic BGRA *textures* (the real capture format)
/// to `out` via a GPU-backed SinkWriter. Validates the live capture->encode path
/// without a desktop. Returns the output file size in bytes.
pub fn encode_test_texture(
    out: &Path,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_mbps: u32,
    frames: u32,
) -> windows::core::Result<u64> {
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_FULL)?;

        // Headless D3D11 device (no output needed — only Desktop Duplication is
        // session-bound; device creation/encoding are not).
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            D3D_DRIVER_TYPE_HARDWARE,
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

        // Device manager so the SinkWriter's encoder accepts GPU textures.
        let mut token = 0u32;
        let mut dm: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut dm)?;
        let dm = dm.unwrap();
        dm.ResetDevice(&device, token)?;

        // The writer (input ARGB32 == BGRA texture; it inserts a GPU NV12
        // converter before the encoder automatically).
        let (writer, stream) = open_segment_writer(out, &dm, width, height, fps, bitrate_mbps)?;

        // One reusable BGRA texture we refill each frame via UpdateSubresource.
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&desc, None, Some(&mut tex))?;
        let tex = tex.unwrap();
        let resource: ID3D11Resource = tex.cast()?;

        let dur = 10_000_000i64 / fps as i64;
        let mut pixels = vec![0u8; (width * height * 4) as usize];

        for f in 0..frames {
            // Animated BGRA pattern.
            for y in 0..height {
                for x in 0..width {
                    let i = ((y * width + x) * 4) as usize;
                    pixels[i] = (x + f * 5) as u8;       // B
                    pixels[i + 1] = (y + f * 3) as u8;   // G
                    pixels[i + 2] = (x ^ y) as u8;       // R
                    pixels[i + 3] = 255;                 // A
                }
            }
            context.UpdateSubresource(&resource, 0, None, pixels.as_ptr() as _, width * 4, 0);
            write_texture_sample(&writer, stream, &tex, f as i64 * dur, dur)?;
        }

        writer.Finalize()?;
    }
    Ok(std::fs::metadata(out).map(|m| m.len()).unwrap_or(0))
}

/// Stitch mp4 `segs` into one `out` by remuxing (no re-encode). Carries both
/// the video and (if present) audio tracks: reads compressed samples from each
/// segment with a SourceReader and passes them through a SinkWriter, rebasing
/// timestamps to be continuous. Per segment, video+audio samples are merged in
/// time order so the writer receives them monotonically.
pub fn concat_segments(segs: &[PathBuf], out: &Path, _fps: u32) -> windows::core::Result<()> {
    unsafe {
        let url = HSTRING::from(out.to_string_lossy().to_string());
        let writer: IMFSinkWriter = MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, None)?;

        let mut v_out: Option<u32> = None;
        let mut a_out: Option<u32> = None;
        let mut began = false;
        let mut offset = 0i64;

        for seg in segs {
            crate::logln!("  concat reading {}", seg.display());
            let surl = HSTRING::from(seg.to_string_lossy().to_string());
            let reader: IMFSourceReader = MFCreateSourceReaderFromURL(PCWSTR(surl.as_ptr()), None)?;

            // Discover this segment's streams (index -> kind) and configure
            // passthrough by selecting each native type.
            let mut v_src: Option<u32> = None;
            let mut a_src: Option<u32> = None;
            let mut i = 0u32;
            loop {
                let native = match reader.GetNativeMediaType(i, 0) {
                    Ok(t) => t,
                    Err(_) => break,
                };
                let major = native.GetGUID(&MF_MT_MAJOR_TYPE)?;
                if major == MFMediaType_Video && v_src.is_none() {
                    reader.SetStreamSelection(i, true)?;
                    reader.SetCurrentMediaType(i, None, &native)?;
                    if v_out.is_none() {
                        let s = writer.AddStream(&native)?;
                        writer.SetInputMediaType(s, &native, None)?;
                        v_out = Some(s);
                    }
                    v_src = Some(i);
                } else if major == MFMediaType_Audio && a_src.is_none() {
                    reader.SetStreamSelection(i, true)?;
                    reader.SetCurrentMediaType(i, None, &native)?;
                    if a_out.is_none() {
                        let s = writer.AddStream(&native)?;
                        writer.SetInputMediaType(s, &native, None)?;
                        a_out = Some(s);
                    }
                    a_src = Some(i);
                }
                i += 1;
            }
            if !began {
                writer.BeginWriting()?;
                began = true;
            }

            // Collect this segment's samples (rebased by offset), merge, write.
            let mut items: Vec<(u32, IMFSample, i64)> = Vec::new();
            let mut seg_end = offset;
            for (src, out_stream) in [(v_src, v_out), (a_src, a_out)] {
                let (Some(src), Some(os)) = (src, out_stream) else { continue };
                loop {
                    let mut flags = 0u32;
                    let mut ts = 0i64;
                    let mut sample: Option<IMFSample> = None;
                    reader.ReadSample(src, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
                    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                        break;
                    }
                    if let Some(sample) = sample {
                        let t = sample.GetSampleTime().unwrap_or(ts);
                        let d = sample.GetSampleDuration().unwrap_or(0);
                        let nt = offset + t;
                        items.push((os, sample, nt));
                        seg_end = seg_end.max(nt + d);
                    }
                }
            }
            items.sort_by_key(|(_, _, t)| *t);
            for (os, sample, t) in &items {
                sample.SetSampleTime(*t)?;
                writer.WriteSample(*os, sample)?;
            }
            offset = seg_end;
        }
        writer.Finalize()?;
    }
    Ok(())
}

pub fn save(_samples: &[&Sample], _out_dir: &Path) -> std::io::Result<std::path::PathBuf> {
    unimplemented!("remux buffered samples to mp4")
}
