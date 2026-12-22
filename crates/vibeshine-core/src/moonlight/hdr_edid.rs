//! Read-only HDR capability discovery for the selected managed connector.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use vibeshine_sdk::{encoder::HdrMetadata, stream::VideoHooks};
use vibeshine_display_engine::capture::{FrameColor, VirtualFrame, VirtualScreenSource};

const MANAGED_DRM: &str = "/sys/devices/faux/vibeshine/drm";
const DRM_CLASS: &str = "/sys/class/drm";
const MAX_EDID_BYTES: u64 = 128 * 256;

/// The managed driver's connector has a fixed HDR10 EDID, including when
/// deliberately disconnected. Never infer HDR from a malformed nonempty EDID.
pub(super) fn installed(source: VirtualScreenSource) -> bool {
    connector_path(source, Path::new(MANAGED_DRM), Path::new(DRM_CLASS)).is_some()
}

/// Advisory only. The display broker must still acquire the lease before
/// the host can open capture. An unknown status never counts as vacant.
pub(super) fn vacant(source: VirtualScreenSource) -> Option<bool> {
    let path = connector_path(source, Path::new(MANAGED_DRM), Path::new(DRM_CLASS))?;
    Some(
        fs::read_to_string(path.join("status")).is_ok_and(|status| status.trim() == "disconnected"),
    )
}

pub(super) fn supports(source: VirtualScreenSource) -> bool {
    let Some(path) = connector_path(source, Path::new(MANAGED_DRM), Path::new(DRM_CLASS)) else {
        return false;
    };
    let Some(bytes) = read_edid(&path) else {
        return false;
    };
    let disconnected =
        fs::read_to_string(path.join("status")).is_ok_and(|status| status.trim() == "disconnected");
    managed_hdr_capable(&bytes, disconnected)
}

fn read_edid(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path.join("edid"))
        .ok()?
        .take(MAX_EDID_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

fn managed_hdr_capable(bytes: &[u8], disconnected: bool) -> bool {
    edid_supports_hdr10(bytes) || (bytes.is_empty() && disconnected)
}

fn connector_path(source: VirtualScreenSource, managed: &Path, class: &Path) -> Option<PathBuf> {
    if source.connector == 0 {
        return None;
    }
    let mut result = None;
    for entry in fs::read_dir(managed).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let name = name.to_str()?;
        let Some(card) = name
            .strip_prefix("card")
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        if source.card.is_some_and(|selected| selected != card) {
            continue;
        }
        let connector = format!("card{card}-Virtual-{}", source.connector);
        let expected = entry.path().join(&connector);
        if fs::canonicalize(class.join(&connector)).ok().as_ref() != Some(&expected) {
            continue;
        }
        if result.is_some() {
            return None;
        }
        result = Some(expected);
    }
    result
}

fn edid_supports_hdr10(bytes: &[u8]) -> bool {
    hdr_static_block(bytes).is_some()
}

fn hdr_static_block(bytes: &[u8]) -> Option<&[u8]> {
    const BLOCK: usize = 128;
    if bytes.len() < BLOCK
        || bytes[..8] != [0, 255, 255, 255, 255, 255, 255, 0]
        || bytes[..BLOCK]
            .iter()
            .fold(0u8, |sum, b| sum.wrapping_add(*b))
            != 0
    {
        return None;
    }
    let count = usize::from(bytes[126]).min(bytes.len() / BLOCK - 1);
    for extension in 0..count {
        let block = &bytes[BLOCK * (extension + 1)..][..BLOCK];
        if block[0] != 2 || block.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) != 0 {
            continue;
        }
        let end = if block[2] == 0 {
            127
        } else {
            usize::from(block[2]).min(127)
        };
        let mut cursor = 4;
        while cursor < end {
            let header = block[cursor];
            let length = usize::from(header & 31);
            let next = cursor + 1 + length;
            if next > end {
                break;
            }
            if header >> 5 == 7
                && length >= 3
                && block[cursor + 1] == 6
                && block[cursor + 2] & 4 != 0
                && block[cursor + 3] & 1 != 0
            {
                return Some(&block[cursor + 1..next]);
            }
            cursor = next;
        }
    }
    None
}

/// Match KWin's static DRM infoframe for this connector only. KWin 6.8
/// copies the EDID frame average into mastering peak, MaxCLL and MaxFALL.
/// A receiving compositor can then clip PQ highlights at that average.
struct KwinLevels {
    primaries_and_white: [u16; 8],
    peak: u16,
    average: u16,
}

impl KwinLevels {
    fn from_edid(bytes: &[u8]) -> Option<Self> {
        let block = hdr_static_block(bytes)?;
        if bytes.len() != (usize::from(bytes[126]) + 1) * 128 {
            return None;
        }
        let (&peak, &average) = (block.get(3)?, block.get(4)?);
        if average == 0 {
            return None;
        }
        let nits = |code: u8| (50.0 * (f64::from(code) / 32.0).exp2()).round() as u16;
        let (peak, average) = (nits(peak), nits(average));
        if peak <= average || peak > 10_000 {
            return None;
        }
        // EDID splits each 10-bit xy coordinate across two bytes. DRM
        // represents the same coordinates in units of 1/50000.
        let primaries_and_white = std::array::from_fn(|i| {
            let low = (bytes[25 + i / 4] >> (6 - 2 * (i % 4))) & 3;
            let value = (u32::from(bytes[27 + i]) << 2) | u32::from(low);
            ((value * 50_000 + 512) / 1024) as u16
        });
        if primaries_and_white.contains(&0) {
            return None;
        }
        Some(Self {
            primaries_and_white,
            peak,
            average,
        })
    }

    fn normalize(&self, color: &mut FrameColor) {
        let FrameColor::Bt2020Pq(bytes) = color else {
            return;
        };
        let Some(md) = HdrMetadata::from_drm_pq(bytes) else {
            return;
        };
        if md.max_mastering_luminance != u32::from(self.average) * 10_000
            || md.max_content_light_level != self.average
            || md.max_frame_average_light_level != self.average
            || md
                .primaries
                .into_iter()
                .chain([md.white_point])
                .flat_map(|point| [point.x, point.y])
                .ne(self.primaries_and_white)
        {
            return;
        }
        // Native DRM hdr_metadata_infoframe, in whole nits. Keep the black
        // level, MaxFALL, chromaticities, padding and actual pixels intact.
        bytes[22..24].copy_from_slice(&self.peak.to_ne_bytes());
        bytes[26..28].copy_from_slice(&self.peak.to_ne_bytes());
    }
}

/// Read once per retained Wayland source. Both encoder setup and subsequent
/// Moonlight HDR updates consume the same normalized frames after reopens.
pub(super) fn frame_hooks(
    source: VirtualScreenSource,
    wayland: bool,
) -> VideoHooks<VirtualFrame, VirtualFrame> {
    let edid = if wayland {
        connector_path(source, Path::new(MANAGED_DRM), Path::new(DRM_CLASS))
            .and_then(|path| read_edid(&path))
    } else {
        None
    };
    retained_hooks(edid.as_deref())
}

fn retained_hooks(edid: Option<&[u8]>) -> VideoHooks<VirtualFrame, VirtualFrame> {
    let mut hooks = VideoHooks::<VirtualFrame, VirtualFrame>::default();
    if let Some(levels) = edid.and_then(KwinLevels::from_edid) {
        hooks.push(move |mut frame, next, _| {
            levels.normalize(&mut frame.color);
            next.call(frame)
        });
    }
    hooks
}

#[cfg(test)]
mod tests {
    use super::*;
    fn checksum(block: &mut [u8]) {
        block[127] = 0;
        block[127] = 0u8.wrapping_sub(block.iter().fold(0u8, |a, b| a.wrapping_add(*b)));
    }
    fn hdr_edid() -> Vec<u8> {
        let mut bytes = vec![0; 256];
        bytes[..8].copy_from_slice(&[0, 255, 255, 255, 255, 255, 255, 0]);
        bytes[126] = 1;
        checksum(&mut bytes[..128]);
        bytes[128] = 2;
        bytes[130] = 8;
        bytes[132..136].copy_from_slice(&[0xe3, 6, 4, 1]);
        checksum(&mut bytes[128..]);
        bytes
    }
    fn managed_edid() -> Vec<u8> {
        let mut bytes = hdr_edid();
        bytes[25..35]
            .copy_from_slice(&[0xee, 0x91, 0xa3, 0x54, 0x4c, 0x99, 0x26, 0x0f, 0x50, 0x54]);
        checksum(&mut bytes[..128]);
        bytes[130] = 11;
        bytes[132..139].copy_from_slice(&[0xe6, 6, 13, 1, 138, 114, 1]);
        checksum(&mut bytes[128..]);
        bytes
    }

    fn kwin_metadata() -> [u8; 32] {
        let mut bytes = [0; 32];
        bytes[4] = 2;
        // Captured on Vibeshine DRM 2.25.7 with KWin 6.8.3.
        for (pair, value) in bytes[6..30].as_chunks_mut::<2>().0.iter_mut().zip([
            31982u16, 16504, 14990, 29980, 7520, 2979, 15625, 16455, 591, 2, 591, 591,
        ]) {
            pair.copy_from_slice(&value.to_ne_bytes());
        }
        bytes
    }

    #[test]
    fn kwin_peak_and_cll_follow_the_connector_through_moonlight() {
        use super::super::hdr::HdrState;
        use crate::encoder::KeepFrame;
        use vibeshine_sdk::{outcome::Decision, stream::VideoProvider};
        let mut edid = managed_edid();
        for (code, peak) in [(138, 993u16), (128, 800)] {
            edid[136] = code;
            checksum(&mut edid[128..]);
            let mut provider = retained_hooks(Some(&edid)).wrap(KeepFrame);
            let frame = VirtualFrame {
                width: 3840,
                height: 2160,
                fourcc: u32::from_le_bytes(*b"XR30"),
                modifier: 0,
                sequence: 17,
                timestamp_ns: 42,
                color: FrameColor::Bt2020Pq(kwin_metadata()),
                gamma_lut: None,
                planes: vec![],
            };
            let mut decision = Decision::fulfilled();
            let frame = provider.encode(frame, &mut decision).unwrap().unwrap();
            decision.validate().unwrap();
            assert_eq!(frame.sequence, 17);
            let color = frame.color;
            assert_eq!(
                provider
                    .encode(frame, &mut decision)
                    .unwrap()
                    .unwrap()
                    .color,
                color
            );
            let FrameColor::Bt2020Pq(raw) = color else {
                panic!()
            };
            let encoder = HdrMetadata::from_drm_pq(&raw).unwrap();
            assert_eq!(encoder.max_mastering_luminance, u32::from(peak) * 10_000);
            let state = HdrState::from_frame(true, color).unwrap();
            assert_eq!(state.metadata, Some(encoder));
            let payload = state.payload();
            assert_eq!(payload[0], 1);
            assert_eq!(
                payload[17..],
                [peak, 2, peak, 591, 0].map(u16::to_le_bytes).concat()
            );
        }
    }

    #[test]
    fn kwin_repair_preserves_unrelated_frames_and_requires_edid_evidence() {
        let levels = KwinLevels::from_edid(&managed_edid()).unwrap();
        let unchanged = |mut color: FrameColor| {
            let original = color;
            levels.normalize(&mut color);
            assert_eq!(color, original);
        };
        unchanged(FrameColor::Srgb);
        unchanged(FrameColor::Unknown);
        for i in [0, 4, 5, 6, 20, 22, 26, 28] {
            let mut bytes = kwin_metadata();
            bytes[i] ^= 1;
            unchanged(FrameColor::Bt2020Pq(bytes));
        }
        assert!(KwinLevels::from_edid(&hdr_edid()).is_none());
        let mut invalid = managed_edid();
        invalid[136] ^= 1;
        assert!(KwinLevels::from_edid(&invalid).is_none());
        for (peak, avg) in [(0, 114), (138, 0), (114, 114), (100, 114), (255, 114)] {
            invalid[136..138].copy_from_slice(&[peak, avg]);
            checksum(&mut invalid[128..]);
            assert!(KwinLevels::from_edid(&invalid).is_none());
        }
    }

    #[test]
    fn requires_valid_cta_pq_and_static_metadata() {
        let bytes = hdr_edid();
        assert!(edid_supports_hdr10(&bytes));
        assert!(!edid_supports_hdr10(&bytes[..128]));
        for offset in [132, 133, 134, 135, 255] {
            let mut invalid = bytes.clone();
            invalid[offset] ^= 1;
            assert!(!edid_supports_hdr10(&invalid));
        }
        for offset in [134, 135] {
            let mut invalid = bytes.clone();
            invalid[offset] = 0;
            checksum(&mut invalid[128..]);
            assert!(!edid_supports_hdr10(&invalid));
        }
        assert!(managed_hdr_capable(&[], true));
        assert!(!managed_hdr_capable(&[], false));
        assert!(!managed_hdr_capable(&[0], true));
    }
    #[test]
    fn rejects_unmanaged_and_ambiguous_connector() {
        use std::os::unix::fs::symlink;
        let root = std::env::temp_dir().join(format!("vibeshine-edid-{}", std::process::id()));
        let managed = root.join("managed");
        let class = root.join("class");
        let card = managed.join("card12");
        let connector = card.join("card12-Virtual-3");
        std::fs::create_dir_all(&connector).unwrap();
        std::fs::create_dir_all(&class).unwrap();
        symlink(&connector, class.join("card12-Virtual-3")).unwrap();
        let source = VirtualScreenSource {
            card: Some(12),
            connector: 3,
        };
        assert_eq!(
            connector_path(source, &managed, &class),
            Some(connector.clone())
        );
        assert!(
            connector_path(
                VirtualScreenSource {
                    card: Some(13),
                    ..source
                },
                &managed,
                &class
            )
            .is_none()
        );
        let other = managed.join("card13/card13-Virtual-3");
        std::fs::create_dir_all(&other).unwrap();
        symlink(&other, class.join("card13-Virtual-3")).unwrap();
        assert_eq!(connector_path(source, &managed, &class), Some(connector));
        assert!(
            connector_path(
                VirtualScreenSource {
                    card: None,
                    ..source
                },
                &managed,
                &class
            )
            .is_none()
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
