//! DLL frame handoff. The provider retains the source allocation, including
//! native handles and GPU ownership, until the last imported lease retires.
use std::{borrow::Cow, num::NonZeroUsize};
use vibeshine_sdk::encoder::{
    Chromaticity, ColorInfo, ColorRange, ColorSpace, CpuFrame, CpuPlane, EncoderFrame, FrameKind,
    HdrMetadata, NativeFormat, NativeFrame, NativeResource, NativeSync, PixelFormat,
};

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CaptureFormat {
    pub width: u32,
    pub height: u32,
    pub input: FrameKind,
    /// The DXGI adapter identity of a native texture; CPU frames have no affinity.
    pub adapter: Option<String>,
}

pub(crate) const SDR_COLOR: ColorInfo = ColorInfo {
    space: ColorSpace::Srgb,
    range: ColorRange::Full,
    hdr: None,
};

pub(crate) type Degradation = (Cow<'static, str>, Cow<'static, str>);

pub(crate) struct Picture {
    pub(crate) replay: bool,
    pub(crate) frame: EncoderFrame,
    pub(crate) degraded: Option<Degradation>,
}

#[repr(C)]
#[derive(Default)]
pub(crate) struct Frame {
    lease: usize,
    timestamp_ns: u64,
    // Exactly one ready D3D11 NT handle or one packed BGRA plane.
    handle: usize,
    bytes: *const u8,
    len: usize,
    stride: usize,
    replay: u32,
    has_hdr: u32,
    xy: [[u16; 2]; 4],
    light: [u16; 2],
    luminance: [u32; 2],
    // A degraded frame still carries a confirmed image.
    reason: *const u8,
    reason_len: usize,
    effect: *const u8,
    effect_len: usize,
}

impl Frame {
    pub(crate) fn export(
        picture: Picture,
        expected: &CaptureFormat,
        sequence: u64,
    ) -> Option<Self> {
        let picture = Box::new(picture);
        let image = &picture.frame;
        if image.kind() != expected.input
            || image.dimensions() != (expected.width, expected.height)
            || image.sequence() != sequence
            || image.validate().is_err()
        {
            return None;
        }
        let mut frame = Self {
            timestamp_ns: image.timestamp_ns(),
            replay: picture.replay.into(),
            ..Default::default()
        };
        let color = image.color()?;
        if color.space != ColorSpace::Srgb || color.range != ColorRange::Full {
            return None;
        }
        if let Some(hdr) = color.hdr {
            frame.has_hdr = 1;
            for (out, c) in frame
                .xy
                .iter_mut()
                .zip(hdr.primaries.into_iter().chain([hdr.white_point]))
            {
                *out = [c.x, c.y];
            }
            frame.light = [
                hdr.max_content_light_level,
                hdr.max_frame_average_light_level,
            ];
            frame.luminance = [hdr.min_mastering_luminance, hdr.max_mastering_luminance];
        }
        match image {
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            EncoderFrame::DmaBuf(_) => return None,
            EncoderFrame::Cpu(cpu) => {
                let plane = cpu.plane_bytes(0)?;
                frame.bytes = plane.as_ptr();
                frame.len = plane.len();
                frame.stride = cpu.planes[0].stride;
            }
            EncoderFrame::Native(texture) => {
                if texture.resource.synchronization() != NativeSync::Ready
                    || texture.subresource_index != 0
                {
                    return None;
                }
                frame.handle = texture.resource.handle().get();
            }
        }
        if let Some((why, effect)) = &picture.degraded {
            frame.reason = why.as_ptr();
            frame.reason_len = why.len();
            frame.effect = effect.as_ptr();
            frame.effect_len = effect.len();
        }
        frame.lease = Box::into_raw(picture) as usize;
        Some(frame)
    }

    pub(crate) fn import(
        self,
        release: unsafe extern "C" fn(usize),
        format: &CaptureFormat,
        sequence: u64,
    ) -> Option<Picture> {
        let lease = Lease {
            token: NonZeroUsize::new(self.lease)?,
            release,
        };
        if self.replay > 1 || self.has_hdr > 1 {
            return None;
        }
        let chroma = |i: usize| Chromaticity {
            x: self.xy[i][0],
            y: self.xy[i][1],
        };
        let mut color = SDR_COLOR;
        if self.has_hdr == 1 {
            if format.input
                != FrameKind::Native(NativeFormat::D3d11Texture(PixelFormat::Rgba16Float))
            {
                return None;
            }
            color.hdr = Some(HdrMetadata {
                primaries: [chroma(0), chroma(1), chroma(2)],
                white_point: chroma(3),
                min_mastering_luminance: self.luminance[0],
                max_mastering_luminance: self.luminance[1],
                max_content_light_level: self.light[0],
                max_frame_average_light_level: self.light[1],
            });
        }
        let text = |ptr: *const u8, len: usize| {
            if ptr.is_null() || !(1..=1024).contains(&len) {
                return None;
            }
            // SAFETY: a successful poll borrows both UTF-8 strings under the lease.
            let bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
            let text = std::str::from_utf8(bytes).ok()?;
            (!text.chars().any(char::is_control)).then(|| Cow::Owned(text.to_owned()))
        };
        let degraded = if self.reason_len == 0 && self.effect_len == 0 {
            None
        } else {
            Some((
                text(self.reason, self.reason_len)?,
                text(self.effect, self.effect_len)?,
            ))
        };
        let (width, height) = (format.width, format.height);
        let frame = match format.input {
            FrameKind::Cpu(PixelFormat::Bgra8) => {
                let row = (width as usize).checked_mul(4)?;
                let span = self
                    .stride
                    .checked_mul((height as usize).checked_sub(1)?)?
                    .checked_add(row)?;
                if self.handle != 0
                    || self.bytes.is_null()
                    || self.stride < row
                    || span != self.len
                    || span > isize::MAX as usize
                {
                    return None;
                }
                // SAFETY: the backend retains this single plane until lease release.
                let bytes = unsafe { std::slice::from_raw_parts(self.bytes, span) }.to_vec();
                EncoderFrame::Cpu(CpuFrame {
                    width,
                    height,
                    format: PixelFormat::Bgra8,
                    color: Some(color),
                    sequence,
                    timestamp_ns: self.timestamp_ns,
                    bytes,
                    planes: vec![CpuPlane {
                        offset: 0,
                        stride: self.stride,
                    }],
                })
            }
            FrameKind::Native(native)
                if self.bytes.is_null() && self.len == 0 && self.handle != usize::MAX =>
            {
                // The DLL owns the handle, texture and device until the encoder's
                // last lease retires. No texture readback or handle transfer.
                let resource =
                    NativeResource::new(NonZeroUsize::new(self.handle)?, NativeSync::Ready, lease);
                EncoderFrame::Native(NativeFrame {
                    width,
                    height,
                    format: native,
                    color: Some(color),
                    sequence,
                    timestamp_ns: self.timestamp_ns,
                    subresource_index: 0,
                    resource,
                })
            }
            _ => return None,
        };
        frame.validate().ok()?;
        Some(Picture {
            frame,
            replay: self.replay != 0,
            degraded,
        })
    }
}

struct Lease {
    token: NonZeroUsize,
    release: unsafe extern "C" fn(usize),
}
impl Drop for Lease {
    fn drop(&mut self) {
        // SAFETY: poll transferred exactly one releasable token. The library
        // remains loaded for the process lifetime, including late frame drops.
        unsafe { (self.release)(self.token.get()) }
    }
}

pub(crate) unsafe extern "C" fn release(token: usize) {
    if token != 0 {
        // SAFETY: the one frame token came from Box::into_raw in export.
        let _ = std::panic::catch_unwind(|| drop(unsafe { Box::from_raw(token as *mut Picture) }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn format(input: FrameKind) -> CaptureFormat {
        CaptureFormat {
            width: 2,
            height: 2,
            input,
            adapter: None,
        }
    }
    fn cpu() -> Picture {
        Picture {
            replay: true,
            degraded: Some((
                "cursor overlay unavailable".into(),
                "using desktop image".into(),
            )),
            frame: EncoderFrame::Cpu(CpuFrame {
                width: 2,
                height: 2,
                format: PixelFormat::Bgra8,
                color: Some(SDR_COLOR),
                sequence: 17,
                timestamp_ns: 123,
                bytes: (0..24).collect(),
                planes: vec![CpuPlane {
                    offset: 3,
                    stride: 12,
                }],
            }),
        }
    }

    #[test]
    fn padded_cpu_frame_preserves_layout_replay_and_explanation() {
        let format = format(FrameKind::Cpu(PixelFormat::Bgra8));
        let frame = Frame::export(cpu(), &format, 17).unwrap();
        let picture = frame.import(release, &format, 17).unwrap();
        assert!(picture.replay);
        assert_eq!(picture.degraded.unwrap().0, "cursor overlay unavailable");
        let EncoderFrame::Cpu(cpu) = picture.frame else {
            panic!("expected CPU image")
        };
        assert_eq!(cpu.bytes, (3..23).collect::<Vec<u8>>());
        assert_eq!(cpu.planes[0].stride, 12);
        assert_eq!((cpu.sequence, cpu.timestamp_ns), (17, 123));
    }

    #[test]
    fn rejects_changed_format_sequence_and_truncated_frame() {
        let format = format(FrameKind::Cpu(PixelFormat::Bgra8));
        assert!(Frame::export(cpu(), &format, 18).is_none());
        let mut bad = format.clone();
        bad.width = 3;
        assert!(Frame::export(cpu(), &bad, 17).is_none());
        let mut wire = Frame::export(cpu(), &format, 17).unwrap();
        wire.len -= 1;
        assert!(wire.import(release, &format, 17).is_none());
    }

    struct Retired(Arc<AtomicUsize>);
    impl Drop for Retired {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    #[test]
    fn native_lease_keeps_provider_texture_until_last_encoder_read() {
        let drops = Arc::new(AtomicUsize::new(0));
        let c = |v| Chromaticity { x: v, y: v + 1 };
        let color = ColorInfo {
            hdr: Some(HdrMetadata {
                primaries: [c(1), c(3), c(5)],
                white_point: c(7),
                min_mastering_luminance: 3,
                max_mastering_luminance: 3000000,
                max_content_light_level: 1500,
                max_frame_average_light_level: 450,
            }),
            ..SDR_COLOR
        };
        let native = NativeFormat::D3d11Texture(PixelFormat::Rgba16Float);
        let format = format(FrameKind::Native(native));
        let picture = Picture {
            replay: false,
            degraded: None,
            frame: EncoderFrame::Native(NativeFrame {
                width: 2,
                height: 2,
                format: native,
                color: Some(color),
                sequence: 4,
                timestamp_ns: 5,
                subresource_index: 0,
                resource: NativeResource::new(
                    NonZeroUsize::new(42).unwrap(),
                    NativeSync::Ready,
                    Retired(drops.clone()),
                ),
            }),
        };
        let wire = Frame::export(picture, &format, 4).unwrap();
        let picture = wire.import(release, &format, 4).unwrap();
        let EncoderFrame::Native(frame) = picture.frame else {
            panic!("expected native frame")
        };
        assert_eq!(frame.color, Some(color));
        assert_eq!(frame.resource.handle().get(), 42);
        let retained = frame.resource.retain();
        drop(frame);
        assert_eq!(drops.load(Ordering::SeqCst), 0);
        std::thread::spawn(move || drop(retained)).join().unwrap();
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}
