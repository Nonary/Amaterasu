//! Moonlight/Sunshine HDR control payload. This carries output color state,
//! independently of the source buffer's storage precision.
#[cfg(target_os = "linux")]
use crate::capture::FrameColor;
use vibeshine_sdk::encoder::HdrMetadata;

/// Sunshine HDR mode control packet, sent reliably after control authentication.
pub(super) const HDR_MODE: u16 = 0x010e;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct HdrState {
    pub enabled: bool,
    pub metadata: Option<HdrMetadata>,
}

impl HdrState {
    #[cfg(not(target_os = "macos"))]
    pub fn enabled(metadata: HdrMetadata) -> Self {
        Self {
            enabled: true,
            metadata: Some(metadata),
        }
    }

    /// Native PQ remains HDR even when mastering metadata is unavailable.
    /// Zero metadata fields indicate unspecified mastering information.
    #[cfg(any(test, not(target_os = "macos")))]
    pub fn enabled_unknown() -> Self {
        Self {
            enabled: true,
            metadata: None,
        }
    }

    pub fn disabled() -> Self {
        Self {
            enabled: false,
            metadata: None,
        }
    }

    /// Obtain metadata from a native PQ frame. Unknown or malformed source
    /// metadata is not evidence of SDR, and must not toggle a live session.
    #[cfg(target_os = "linux")]
    pub fn from_frame(negotiated_hdr: bool, color: FrameColor) -> Option<Self> {
        if !negotiated_hdr {
            return Some(Self::disabled());
        }
        match color {
            FrameColor::Bt2020Pq(bytes) => Some(
                HdrMetadata::from_drm_pq(&bytes).map_or_else(Self::enabled_unknown, Self::enabled),
            ),
            FrameColor::Srgb | FrameColor::Unknown => None,
        }
    }

    /// Enabled byte followed by Sunshine's RGB primaries, white point and five
    /// light-level fields, encoded as little-endian u16. The SDK supplies max
    /// mastering luminance in 1/10,000 nit and the wire uses integer nits.
    pub fn payload(self) -> [u8; 27] {
        let mut out = [0; 27];
        out[0] = u8::from(self.enabled);
        if self.enabled
            && let Some(metadata) = self.metadata
        {
            let mut offset = 1;
            let mut push = |value: u16| {
                out[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
                offset += 2;
            };
            for point in metadata.primaries {
                push(point.x);
                push(point.y);
            }
            push(metadata.white_point.x);
            push(metadata.white_point.y);
            push((metadata.max_mastering_luminance / 10_000).min(u32::from(u16::MAX)) as u16);
            push(metadata.min_mastering_luminance.min(u32::from(u16::MAX)) as u16);
            push(metadata.max_content_light_level);
            push(metadata.max_frame_average_light_level);
            // The SDK has no measured full-frame display luminance.
            push(0);
        }
        out
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use vibeshine_sdk::encoder::Chromaticity;

    #[test]
    #[ignore = "requires the Moonlight Common C HDR control oracle"]
    fn moonlight_hdr_metadata_round_trip() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let metadata = HdrMetadata {
            primaries: [
                Chromaticity { x: 35400, y: 14600 },
                Chromaticity { x: 8500, y: 39850 },
                Chromaticity { x: 6550, y: 2300 },
            ],
            white_point: Chromaticity { x: 15635, y: 16450 },
            min_mastering_luminance: 30,
            max_mastering_luminance: 10_000_000,
            max_content_light_level: 1000,
            max_frame_average_light_level: 400,
        };
        for enabled in [HdrState::enabled(metadata), HdrState::enabled_unknown()] {
            let payload = enabled.payload();
            let mut oracle = Command::new(
                std::env::var_os("VIBESHINE_TEST_MOONLIGHT_HDR_ORACLE")
                    .expect("set HDR oracle path"),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
            let mut stdin = oracle.stdin.take().unwrap();
            stdin.write_all(&payload).unwrap();
            stdin.write_all(&HdrState::disabled().payload()).unwrap();
            drop(stdin);
            let output = oracle.wait_with_output().unwrap();
            assert!(output.status.success());
            assert_eq!(output.stdout, payload);
        }
    }

    #[test]
    fn payload_matches_moonlight_hdr_metadata_units_and_disable() {
        let metadata = HdrMetadata {
            primaries: [
                Chromaticity { x: 35400, y: 14600 },
                Chromaticity { x: 8500, y: 39850 },
                Chromaticity { x: 6550, y: 2300 },
            ],
            white_point: Chromaticity { x: 15635, y: 16450 },
            min_mastering_luminance: 30,
            max_mastering_luminance: 10_000_000,
            max_content_light_level: 1000,
            max_frame_average_light_level: 400,
        };
        let payload = HdrState::enabled(metadata).payload();
        assert_eq!(payload[0], 1);
        let words: Vec<_> = payload[1..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| u16::from_le_bytes([v[0], v[1]]))
            .collect();
        assert_eq!(
            words,
            [
                35400, 14600, 8500, 39850, 6550, 2300, 15635, 16450, 1000, 30, 1000, 400, 0
            ]
        );
        assert_eq!(HdrState::disabled().payload(), [0; 27]);
    }

    #[test]
    fn unknown_hdr_metadata_does_not_signal_a_false_sdr_transition() {
        assert_eq!(HdrState::from_frame(true, FrameColor::Unknown), None);
        assert_eq!(HdrState::from_frame(true, FrameColor::Srgb), None);
        assert_eq!(
            HdrState::from_frame(false, FrameColor::Unknown),
            Some(HdrState::disabled())
        );
        let unknown = HdrState::from_frame(true, FrameColor::Bt2020Pq([0; 32])).unwrap();
        assert_eq!(unknown, HdrState::enabled_unknown());
        assert_eq!(unknown.payload()[0], 1);
        assert!(unknown.payload()[1..].iter().all(|byte| *byte == 0));
    }
}
