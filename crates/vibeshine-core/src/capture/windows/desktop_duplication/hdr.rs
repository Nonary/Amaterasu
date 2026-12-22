use super::super::gdi;
use super::{CaptureError, CaptureResult, locate, luid_string};
use vibeshine_sdk::encoder::{Chromaticity, ColorInfo, ColorRange, ColorSpace, HdrMetadata};
use windows::{
    Win32::Graphics::Dxgi::{
        Common::{
            DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
        },
        DXGI_OUTPUT_DESC1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput6,
    },
    core::Interface,
};

/// Current HDR state of a Windows output, reported by its DXGI driver.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WindowsHdr {
    pub metadata: Option<HdrMetadata>,
    /// Panel-wide luminance in cd/m². Zero means Windows did not provide it.
    pub max_full_frame_luminance: u16,
}

impl WindowsHdr {
    /// DXGI and WGC FP16 frames carry full-range, linear scRGB.
    pub fn color(self) -> ColorInfo {
        ColorInfo {
            // Rgba16Float selects the linear transfer function in the encoder contract.
            space: ColorSpace::Srgb,
            range: ColorRange::Full,
            hdr: self.metadata,
        }
    }
}

/// Observes the display state only. HDR changes initiated by another application
/// invalidate this factory's cached output description.
pub(crate) struct HdrMonitor {
    factory: IDXGIFactory1,
    name: String,
    adapter_id: String,
    monitor: isize,
    devices: Vec<String>,
    hdr: WindowsHdr,
}

impl HdrMonitor {
    pub(crate) fn new(name: &str, adapter_id: &str, output: &IDXGIOutput) -> CaptureResult<Self> {
        // SAFETY: DXGI owns the output and the adapter in its parent chain.
        let (monitor, factory) = unsafe {
            let desc = output.GetDesc().map_err(|error| {
                CaptureError::windows("DXGI could not resolve the HDR monitor handle", error)
            })?;
            let factory = output
                .GetParent::<IDXGIAdapter1>()
                .and_then(|adapter| adapter.GetParent::<IDXGIFactory1>())
                .map_err(|error| {
                    CaptureError::windows("DXGI could not resolve the HDR output inventory", error)
                })?;
            (desc.Monitor.0 as isize, factory)
        };
        let hdr = active_hdr(output)?;
        let devices = gdi::select(Some(name))?.output().devices;
        let mut state = Self {
            factory,
            name: name.to_owned(),
            adapter_id: adapter_id.to_owned(),
            monitor,
            devices,
            hdr,
        };
        state.current()?;
        Ok(state)
    }

    pub(crate) fn current(&mut self) -> CaptureResult<WindowsHdr> {
        // SAFETY: the factory encloses the enumerated output's cached state.
        if !unsafe { self.factory.IsCurrent() }.as_bool() {
            let (adapter, output) = locate(&self.name)?;
            // SAFETY: both refreshed interfaces are live and belong to the same inventory.
            let (monitor, factory) = unsafe {
                let desc = output.GetDesc().map_err(|error| {
                    CaptureError::windows("DXGI could not recheck the HDR monitor handle", error)
                })?;
                let factory = adapter.GetParent::<IDXGIFactory1>().map_err(|error| {
                    CaptureError::windows("DXGI could not refresh the HDR output inventory", error)
                })?;
                (desc.Monitor.0 as isize, factory)
            };
            if monitor != self.monitor || luid_string(&adapter)? != self.adapter_id {
                return Err(CaptureError::new(
                    "The HDR monitor no longer matches its pinned Windows output and adapter",
                ));
            }
            gdi::verify_devices(&self.name, &self.devices)?;
            let hdr = active_hdr(&output)?;
            if !unsafe { factory.IsCurrent() }.as_bool() {
                return Err(CaptureError::new(
                    "The Windows output inventory changed while verifying capture HDR",
                ));
            }
            self.factory = factory;
            self.hdr = hdr;
        }
        Ok(self.hdr)
    }
}

pub(crate) fn probe_hdr(
    name: &str,
    pinned_adapter: Option<&str>,
) -> CaptureResult<Option<WindowsHdr>> {
    let (adapter, output) = locate(name)?;
    if let Some(expected) = pinned_adapter
        && luid_string(&adapter)? != expected
    {
        return Err(CaptureError::new(
            "The pinned HDR monitor now belongs to a different DXGI adapter",
        ));
    }
    let state = hdr_state(&output)?;
    // SAFETY: the adapter came from the same factory as this output.
    let factory: IDXGIFactory1 = unsafe { adapter.GetParent() }.map_err(|error| {
        CaptureError::windows("DXGI could not resolve the HDR output inventory", error)
    })?;
    if !unsafe { factory.IsCurrent() }.as_bool() {
        return Err(CaptureError::new(
            "The Windows output inventory changed while inspecting HDR state",
        ));
    }
    Ok(state)
}

fn active_hdr(output: &IDXGIOutput) -> CaptureResult<WindowsHdr> {
    hdr_state(output)?.ok_or(CaptureError::new(
        "The selected Windows output is currently SDR",
    ))
}

fn hdr_state(output: &IDXGIOutput) -> CaptureResult<Option<WindowsHdr>> {
    let output: IDXGIOutput6 = output.cast().map_err(|error| {
        CaptureError::windows("DXGI cannot verify HDR state on the selected output", error)
    })?;
    // SAFETY: the interface encloses the pinned Windows output.
    let desc = unsafe { output.GetDesc1() }.map_err(|error| {
        CaptureError::windows(
            "DXGI could not read HDR state for the selected output",
            error,
        )
    })?;
    classify(&desc)
}

fn classify(desc: &DXGI_OUTPUT_DESC1) -> CaptureResult<Option<WindowsHdr>> {
    match desc.ColorSpace {
        DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 => Ok(None),
        DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 => {
            let max_full_frame_luminance = if desc.MaxFullFrameLuminance.is_finite()
                && desc.MaxFullFrameLuminance > 0.0
                && desc.MaxFullFrameLuminance <= desc.MaxLuminance
            {
                desc.MaxFullFrameLuminance.round() as u16
            } else {
                0
            };
            Ok(Some(WindowsHdr {
                metadata: mastering_metadata(desc),
                max_full_frame_luminance,
            }))
        }
        _ => Err(CaptureError::new(
            "DXGI reported an unrecognized color space for the selected Windows output",
        )),
    }
}

fn mastering_metadata(desc: &DXGI_OUTPUT_DESC1) -> Option<HdrMetadata> {
    fn chromaticity([x, y]: [f32; 2]) -> Option<Chromaticity> {
        (x > 0.0 && y > 0.0 && x + y <= 1.00001).then(|| Chromaticity {
            x: (x * 50_000.0).round() as u16,
            y: (y * 50_000.0).round() as u16,
        })
    }
    let primaries = [
        chromaticity(desc.RedPrimary)?,
        chromaticity(desc.GreenPrimary)?,
        chromaticity(desc.BluePrimary)?,
    ];
    if !desc.MinLuminance.is_finite()
        || !desc.MaxLuminance.is_finite()
        || desc.MinLuminance < 0.0
        || desc.MaxLuminance <= desc.MinLuminance
        || desc.MaxLuminance > f32::from(u16::MAX)
        || primaries[0] == primaries[1]
        || primaries[0] == primaries[2]
        || primaries[1] == primaries[2]
    {
        return None;
    }
    Some(HdrMetadata {
        primaries,
        white_point: chromaticity(desc.WhitePoint)?,
        min_mastering_luminance: (desc.MinLuminance * 10_000.0).round() as u32,
        max_mastering_luminance: (desc.MaxLuminance * 10_000.0).round() as u32,
        // DXGI describes the display's limits. Neither limit measures content.
        max_content_light_level: 0,
        max_frame_average_light_level: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dxgi_color_space_proves_active_hdr_independently_of_metadata() {
        let mut desc = DXGI_OUTPUT_DESC1 {
            ColorSpace: DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            RedPrimary: [0.68, 0.32],
            GreenPrimary: [0.265, 0.69],
            BluePrimary: [0.15, 0.06],
            WhitePoint: [0.3127, 0.329],
            MinLuminance: 0.005,
            MaxLuminance: 990.5,
            MaxFullFrameLuminance: 436.0,
            ..Default::default()
        };
        assert_eq!(classify(&desc).unwrap(), None);
        desc.ColorSpace = DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020;
        let hdr = classify(&desc).unwrap().unwrap();
        let color = hdr.color();
        assert_eq!(color.space, ColorSpace::Srgb);
        assert_eq!(color.range, ColorRange::Full);
        let metadata = color.hdr.unwrap();
        assert_eq!(metadata.primaries[0], Chromaticity { x: 34000, y: 16000 });
        assert_eq!(metadata.white_point, Chromaticity { x: 15635, y: 16450 });
        assert_eq!(metadata.min_mastering_luminance, 50);
        assert_eq!(metadata.max_mastering_luminance, 9_905_000);
        assert_eq!(metadata.max_content_light_level, 0);
        assert_eq!(metadata.max_frame_average_light_level, 0);
        assert_eq!(hdr.max_full_frame_luminance, 436);

        desc.RedPrimary = [f32::NAN, 0.0];
        desc.MaxFullFrameLuminance = f32::INFINITY;
        let hdr = classify(&desc).unwrap().unwrap();
        assert_eq!(hdr.color().hdr, None);
        assert_eq!(hdr.max_full_frame_luminance, 0);
        desc.ColorSpace.0 = -1;
        assert!(classify(&desc).is_err());
        desc.ColorSpace = DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709;
        assert_eq!(classify(&desc).unwrap(), None);
    }
}
