//! Bounded GameStream video packetization and Reed–Solomon parity.
pub(super) mod fec;
mod hevc;
mod pyrf;
mod pyrowave_plan;

use super::negotiation::PyroWire;
use std::borrow::Cow;
use vibeshine_sdk::encoder::{Codec, PyroWaveFrame, PyroWaveFraming};

const RTP_BYTES: usize = 16;
const NV_BYTES: usize = 16;
const FRAME_BYTES: usize = 8;
const CAPTURE_TIMING_BYTES: usize = 8;

pub(super) const fn frame_header_bytes(capture_timing: bool) -> usize {
    FRAME_BYTES
        + if capture_timing {
            CAPTURE_TIMING_BYTES
        } else {
            0
        }
}

#[cfg(target_os = "linux")]
pub(super) fn capture_clock_ns() -> u64 {
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

#[cfg(target_os = "macos")]
pub(super) use vibeshine_display_engine::macos::capture_clock_ns;

#[cfg(windows)]
pub(super) fn capture_clock_ns() -> u64 {
    crate::capture::monotonic_us().map_or(0, |time| time.saturating_mul(1_000))
}

fn frame_timing(source_ns: u64, now_ns: u64) -> (u16, u64) {
    match now_ns.checked_sub(source_ns) {
        Some(elapsed) if source_ns >= 1_000 => {
            let latency = elapsed.saturating_add(50_000) / 100_000;
            (
                latency.clamp(1, u64::from(u16::MAX)) as u16,
                source_ns / 1_000,
            )
        }
        _ => (0, 0),
    }
}
const MAX_PACKETS: usize = 1023;
const MAX_ACCESS_UNIT_BYTES: usize = 8 * 1024 * 1024;
const STREAM_INDEX_MASK: u32 = 0x00ff_ffff;

#[derive(Clone, Copy)]
pub(super) struct VideoConfig {
    /// NV header plus payload. The UDP datagram adds 16 RTP header bytes.
    pub packet_size: usize,
    pub fec_percentage: u8,
    pub min_parity_shards: u8,
    pub max_fec_blocks: u8,
    pub capture_timing: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum VideoError {
    InvalidPacketSize,
    InvalidFec,
    InvalidBlockCount,
    FecWorkLimit,
    InvalidAnnexB,
    InvalidAv1,
    InvalidPyroWave,
    AccessUnitTooLarge,
    TooManyPackets,
}

impl std::fmt::Display for VideoError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "GameStream video packetization: {self:?}")
    }
}

impl std::error::Error for VideoError {}

/// Sequence numbers are consumed when the frame is packetized, including if
/// the socket later drops any of its packets.
pub(super) struct VideoPacketizer {
    config: VideoConfig,
    payload_bytes: usize,
    stream_index: u32,
}

// The trusted encoder returns a little-endian count and length before
// each packet. Validate the entire list before publishing a native frame.
fn native_picture(mut list: &[u8]) -> Result<Vec<u8>, VideoError> {
    fn word(list: &mut &[u8]) -> Result<usize, VideoError> {
        let (word, tail) = list
            .split_first_chunk::<4>()
            .ok_or(VideoError::InvalidPyroWave)?;
        *list = tail;
        Ok(u32::from_le_bytes(*word) as usize)
    }
    if list.len() > MAX_ACCESS_UNIT_BYTES {
        return Err(VideoError::AccessUnitTooLarge);
    }
    let count = word(&mut list)?;
    if count == 0 || count > list.len() / 8 {
        return Err(VideoError::InvalidPyroWave);
    }
    let mut bytes = Vec::with_capacity(list.len() - count * 4);
    for _ in 0..count {
        let size = word(&mut list)?;
        if size == 0 || !size.is_multiple_of(4) || size > list.len() {
            return Err(VideoError::InvalidPyroWave);
        }
        bytes.extend_from_slice(&list[..size]);
        list = &list[size..];
    }
    if !list.is_empty() {
        return Err(VideoError::InvalidPyroWave);
    }
    Ok(bytes)
}

impl VideoPacketizer {
    pub fn packetize_pyrowave_wire(
        &mut self,
        access_unit: &[u8],
        metadata: &PyroWaveFrame,
        wire: PyroWire,
        frame_index: u32,
        timestamp: u32,
        source_ns: u64,
    ) -> Result<Vec<Vec<u8>>, VideoError> {
        let native;
        let picture = if matches!(wire, PyroWire::Native | PyroWire::Foundation) {
            if metadata.critical_bytes != 0 {
                return Err(VideoError::InvalidPyroWave);
            }
            native = native_picture(access_unit)?;
            if wire == PyroWire::Foundation {
                return self.packetize_pyrf(&native, frame_index, timestamp);
            }
            &native[..]
        } else {
            access_unit
        };
        self.packetize_pyrowave(
            picture,
            metadata,
            wire.encoder_framing(),
            frame_index,
            timestamp,
            source_ns,
        )
    }

    pub fn new(config: VideoConfig) -> Result<Self, VideoError> {
        if !(256..=1392).contains(&config.packet_size) {
            return Err(VideoError::InvalidPacketSize);
        }
        fec::validate_config(config)?;
        Ok(Self::from_config(config))
    }

    /// A PyroWave session may explicitly disable critical parity.
    #[cfg(any(test, not(target_os = "macos")))]
    pub fn new_pyrowave(config: VideoConfig) -> Result<Self, VideoError> {
        if !(256..=1392).contains(&config.packet_size) {
            return Err(VideoError::InvalidPacketSize);
        }
        if !(1..=4).contains(&config.max_fec_blocks) {
            return Err(VideoError::InvalidBlockCount);
        }
        if config.fec_percentage != 0 {
            fec::validate_config(config)?;
        }
        Ok(Self::from_config(config))
    }

    fn from_config(config: VideoConfig) -> Self {
        Self {
            config,
            payload_bytes: config.packet_size - NV_BYTES,
            stream_index: 0,
        }
    }

    pub(super) fn adjust_parity(&mut self, percentage: u8) -> Result<(), VideoError> {
        let next = VideoConfig {
            fec_percentage: percentage,
            ..self.config
        };
        fec::validate_config(next)?;
        self.config = next;
        Ok(())
    }

    pub fn packetize_standard(
        &mut self,
        codec: Codec,
        access_unit: &[u8],
        encoder_keyframe: bool,
        frame_index: u32,
        timestamp: u32,
        source_ns: u64,
    ) -> Result<Vec<Vec<u8>>, VideoError> {
        if access_unit.len() > MAX_ACCESS_UNIT_BYTES {
            return Err(VideoError::AccessUnitTooLarge);
        }
        let access_unit = match codec {
            Codec::H264 | Codec::Hevc => {
                let (prepared, headers, nal_header_bytes) = if codec == Codec::H264 {
                    let (prepared, headers) = prepare_h264(access_unit)?;
                    (prepared, headers, 1)
                } else {
                    let (prepared, headers) = hevc::prepare(access_unit)?;
                    (prepared, headers, 2)
                };
                let header_bytes = frame_header_bytes(self.config.capture_timing);
                if headers.idr != encoder_keyframe
                    || (headers.idr
                        && headers.picture + header_bytes + nal_header_bytes > self.payload_bytes)
                {
                    return Err(VideoError::InvalidAnnexB);
                }
                prepared
            }
            Codec::Av1 => {
                if !vibeshine_encode::av1_access_unit_is_framed(access_unit, encoder_keyframe) {
                    return Err(VideoError::InvalidAv1);
                }
                Cow::Borrowed(access_unit)
            }
            Codec::PyroWave => return Err(VideoError::InvalidPyroWave),
        };
        self.packetize_with_fec(
            &access_unit,
            encoder_keyframe,
            frame_index,
            timestamp,
            source_ns,
        )
    }

    /// Packetize one intra-coded PyroWave frame. Record starts are carried in
    /// the protected NV header, so a receiver recovering a missing shard can
    /// resume at the next intact record.
    pub fn packetize_pyrowave(
        &mut self,
        access_unit: &[u8],
        metadata: &PyroWaveFrame,
        framing: PyroWaveFraming,
        frame_index: u32,
        timestamp: u32,
        source_ns: u64,
    ) -> Result<Vec<Vec<u8>>, VideoError> {
        if access_unit.len() > MAX_ACCESS_UNIT_BYTES {
            return Err(VideoError::AccessUnitTooLarge);
        }
        if access_unit.is_empty()
            || metadata.critical_bytes > access_unit.len()
            || (framing == PyroWaveFraming::LengthPrefixed && metadata.critical_bytes != 0)
        {
            return Err(VideoError::InvalidPyroWave);
        }
        let header_bytes = frame_header_bytes(self.config.capture_timing);
        let total_bytes = access_unit.len() + header_bytes;
        let total_shards = total_bytes.div_ceil(self.payload_bytes);
        let critical_shards = if metadata.critical_bytes == 0 {
            0
        } else {
            (header_bytes + metadata.critical_bytes)
                .div_ceil(self.payload_bytes)
                .min(total_shards)
        };
        let record_starts = if critical_shards > 0 {
            record_start_shards(access_unit, self.payload_bytes, header_bytes)?
        } else {
            vec![]
        };
        let blocks = pyrowave_plan::plan(
            total_shards,
            critical_shards,
            self.config.fec_percentage,
            self.config.min_parity_shards.max(2),
            metadata.detail_fec_percentage,
            metadata.frame_wire_budget,
            self.config.packet_size,
            self.config.max_fec_blocks,
        )?;
        let mut header = self.frame_header(true, total_bytes, source_ns);
        header[6..8].copy_from_slice(&(critical_shards as u16).to_le_bytes());
        let mut frame = Vec::with_capacity(total_bytes);
        frame.extend_from_slice(&header[..header_bytes]);
        frame.extend_from_slice(access_unit);
        self.packetize_pyrowave_blocks(&frame, &blocks, &record_starts, frame_index, timestamp)
    }

    fn frame_header(
        &self,
        idr: bool,
        total_bytes: usize,
        source_ns: u64,
    ) -> [u8; FRAME_BYTES + CAPTURE_TIMING_BYTES] {
        let mut header = [0; FRAME_BYTES + CAPTURE_TIMING_BYTES];
        header[0] = 1;
        header[3] = if idr { 2 } else { 1 };
        let last_payload = ((total_bytes - 1) % self.payload_bytes + 1) as u16;
        header[4..6].copy_from_slice(&last_payload.to_le_bytes());
        let (latency, capture_us) = frame_timing(source_ns, capture_clock_ns());
        header[1..3].copy_from_slice(&latency.to_le_bytes());
        header[FRAME_BYTES..].copy_from_slice(&capture_us.to_le_bytes());
        header
    }
}

fn record_start_shards(
    bytes: &[u8],
    payload: usize,
    header_bytes: usize,
) -> Result<Vec<bool>, VideoError> {
    let mut starts = vec![false; (bytes.len() + header_bytes).div_ceil(payload)];
    let mut offset = 0usize;
    while offset < bytes.len() {
        let record = bytes
            .get(offset..offset.saturating_add(8))
            .ok_or(VideoError::InvalidPyroWave)?;
        if offset == 0 || (offset + header_bytes).is_multiple_of(payload) {
            starts[(offset + header_bytes) / payload] = true;
        }
        let first = u32::from_le_bytes(record[..4].try_into().expect("four bytes"));
        let size = if first == u32::MAX {
            let words = u32::from_le_bytes(record[4..8].try_into().expect("four bytes")) as usize;
            words
                .checked_mul(4)
                .and_then(|size| size.checked_add(8))
                .ok_or(VideoError::InvalidPyroWave)?
        } else if first & 0x8000_0000 != 0 {
            8
        } else {
            (((first >> 16) & 0xfff) as usize) * 4
        };
        if size < 8 || size > bytes.len() - offset {
            return Err(VideoError::InvalidPyroWave);
        }
        offset += size;
    }
    Ok(starts)
}

struct NalHeaders {
    idr: bool,
    picture: usize,
}

fn data_shard_header(
    stream_index: u32,
    frame_index: u32,
    packet_index: usize,
    packet_count: usize,
    payload_bytes: usize,
) -> Vec<u8> {
    let mut packet = Vec::with_capacity(RTP_BYTES + NV_BYTES + payload_bytes);
    packet.resize(RTP_BYTES + NV_BYTES, 0);
    // RTP and FEC transport fields stay zero until after parity generation.
    packet[16..20].copy_from_slice(&(stream_index << 8).to_le_bytes());
    packet[20..24].copy_from_slice(&frame_index.to_le_bytes());
    packet[24] = 1
        | if packet_index == 0 { 4 } else { 0 }
        | if packet_index + 1 == packet_count {
            2
        } else {
            0
        };
    packet[26] = 0x10;
    packet
}

/// The receiver identifies an IDR by parsing the first packet despite the
/// short-frame header's IDR flag. For this SDR profile omit nonessential
/// access-unit delimiters and SEI, which can otherwise push the first slice
/// out of the first packet. Preserve picture data and SPS/PPS with their VUI.
fn prepare_h264(bytes: &[u8]) -> Result<(Cow<'_, [u8]>, NalHeaders), VideoError> {
    let mut sps = false;
    let mut pps = false;
    let mut picture = None;
    let mut compacted = None;
    let mut copy_from = 0;
    let mut omitted = 0;
    for (prefix, header, end) in annex_b_units(bytes)? {
        let byte = *bytes
            .get(header)
            .filter(|_| header < end)
            .ok_or(VideoError::InvalidAnnexB)?;
        let kind = byte & 0x1f;
        if byte & 0x80 != 0 || !(1..=23).contains(&kind) {
            return Err(VideoError::InvalidAnnexB);
        }
        match kind {
            6 | 9 => {
                compacted
                    .get_or_insert_with(|| Vec::with_capacity(bytes.len()))
                    .extend_from_slice(&bytes[copy_from..prefix]);
                copy_from = end;
                omitted += end - prefix;
            }
            7 => sps = true,
            8 => pps = true,
            5 if !sps || !pps => return Err(VideoError::InvalidAnnexB),
            1 | 5 => {
                let idr = kind == 5;
                let headers = picture.get_or_insert(NalHeaders {
                    idr,
                    picture: header - omitted,
                });
                if headers.idr != idr {
                    return Err(VideoError::InvalidAnnexB);
                }
            }
            _ => {}
        }
    }
    let headers = picture.ok_or(VideoError::InvalidAnnexB)?;
    let prepared = match compacted {
        Some(mut output) => {
            output.extend_from_slice(&bytes[copy_from..]);
            Cow::Owned(output)
        }
        None => Cow::Borrowed(bytes),
    };
    Ok((prepared, headers))
}

fn annex_b_units(bytes: &[u8]) -> Result<impl Iterator<Item = (usize, usize, usize)>, VideoError> {
    let mut zero_run = 0;
    let mut starts = bytes
        .iter()
        .copied()
        .enumerate()
        .filter_map(move |(index, byte)| {
            let start = (byte == 1 && zero_run >= 2).then(|| (index - zero_run, index + 1));
            zero_run = if byte == 0 { zero_run + 1 } else { 0 };
            start
        })
        .peekable();
    if starts.peek().is_none_or(|&(prefix, _)| prefix != 0) {
        return Err(VideoError::InvalidAnnexB);
    }
    Ok(std::iter::from_fn(move || {
        let (prefix, header) = starts.next()?;
        let end = starts.peek().map_or(bytes.len(), |&(next, _)| next);
        Some((prefix, header, end))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pyrowave_records() -> Vec<u8> {
        // Sequence header, padding to the next shard, and one 8-byte record.
        let mut frame = vec![0, 0, 0, 0x80, 0, 0, 0, 0];
        frame.extend_from_slice(&u32::MAX.to_le_bytes());
        frame.extend_from_slice(&54u32.to_le_bytes());
        frame.resize(232, 0);
        frame.extend_from_slice(&0x0002_0000u32.to_le_bytes());
        frame.extend_from_slice(&[1, 2, 3, 4]);
        frame
    }

    fn pyrowave_packetizer() -> VideoPacketizer {
        VideoPacketizer::new(VideoConfig {
            packet_size: 256,
            fec_percentage: 20,
            min_parity_shards: 2,
            max_fec_blocks: 4,
            capture_timing: false,
        })
        .unwrap()
    }

    #[test]
    fn hevc_requires_ordered_parameter_sets_and_the_irap_in_the_first_shard() {
        let mut sender = pyrowave_packetizer();
        let vps = [0, 0, 0, 1, 64, 1, 0x80];
        let sps = [0, 0, 1, 66, 1, 0x80];
        let pps = [0, 0, 1, 68, 1, 0x80];
        let cra = [0, 0, 1, 42, 1, 0x80];
        let p = [0, 0, 0, 1, 2, 1, 0x80];
        let aud = [0, 0, 1, 70, 1, 0x80];
        let sei = [0, 0, 1, 78, 1, 0x80];
        let bad_header = [0, 0, 1, 68, 0, 0x80];
        let mut long_sps = sps.to_vec();
        long_sps.resize(240, 0x80);
        for picture in [
            [&sps[..], &pps, &cra].concat(),
            [&vps[..], &pps, &sps, &cra].concat(),
            [&vps[..], &sps, &bad_header, &cra].concat(),
            [&vps[..], &long_sps, &pps, &cra].concat(),
            p.to_vec(),
        ] {
            assert_eq!(
                sender.packetize_standard(Codec::Hevc, &picture, true, 1, 90_000, 0),
                Err(VideoError::InvalidAnnexB)
            );
        }
        let expected = [&vps[..], &sps, &pps, &cra].concat();
        let picture = [&aud[..], &vps, &sps, &pps, &sei, &cra].concat();
        let packets = sender
            .packetize_standard(Codec::Hevc, &picture, true, 1, 90_000, 0)
            .unwrap();
        assert_eq!(packets[0][35], 2);
        assert_eq!(&packets[0][40..40 + expected.len()], &expected);
        assert_eq!(&packets[0][2..4], &0u16.to_be_bytes());
        let packets = sender
            .packetize_standard(Codec::Hevc, &p, false, 2, 91_500, 0)
            .unwrap();
        assert_eq!(packets[0][35], 1);
        assert_eq!(&packets[0][40..40 + p.len()], &p);
    }

    #[test]
    fn av1_preserves_low_overhead_obus_and_trims_the_last_shard() {
        let mut sender = pyrowave_packetizer();
        sender.config.capture_timing = true;
        let source_ns = capture_clock_ns().saturating_sub(1_000_000);
        for invalid in [
            &[0x32, 1, 0x80][..],            // Missing keyframe sequence header.
            &[0x0a, 1, 0x80, 0x30, 0x80],    // Missing OBU size field.
            &[0x0a, 1, 0x80, 0x32, 2, 0x80], // Truncated OBU payload.
            &[0x32, 1, 0x80, 0x0a, 1, 0x80], // Sequence header after its frame.
        ] {
            assert_eq!(
                sender.packetize_standard(Codec::Av1, invalid, true, 1, 90_000, source_ns),
                Err(VideoError::InvalidAv1)
            );
        }
        // Temporal delimiter, sequence, metadata, and a 240-byte Frame OBU.
        let mut picture = vec![0x12, 0, 0x0a, 1, 0x80, 0x2a, 1, 0x80, 0x32, 0xf0, 1];
        picture.resize(picture.len() + 240, 0x80);
        let packets = sender
            .packetize_standard(Codec::Av1, &picture, true, 1, 90_000, source_ns)
            .unwrap();
        assert_eq!(packets.len(), 4);
        assert_eq!(packets[0][35], 2);
        assert_eq!(&packets[0][36..38], &27u16.to_le_bytes());
        assert_eq!(&packets[0][40..48], &(source_ns / 1_000).to_le_bytes());
        assert_eq!(&packets[0][48..], &picture[..224]);
        assert_eq!(&packets[1][32..59], &picture[224..]);
        assert_eq!(&packets[0][2..4], &0u16.to_be_bytes());
        let p = [0x32, 1, 0x80];
        let packets = sender
            .packetize_standard(Codec::Av1, &p, false, 2, 91_500, 0)
            .unwrap();
        assert_eq!(packets[0][35], 1);
        assert_eq!(&packets[0][36..38], &19u16.to_le_bytes());
    }

    #[test]
    fn capture_timing_extends_the_pyrowave_header_and_critical_prefix() {
        let mut packetizer = pyrowave_packetizer();
        packetizer.config.capture_timing = true;
        let picture = pyrowave_records();
        let source_ns = capture_clock_ns() - 5_000_000;
        let packets = packetizer
            .packetize_pyrowave(
                &picture,
                &PyroWaveFrame {
                    critical_bytes: 232,
                    detail_fec_percentage: 0,
                    frame_wire_budget: 0,
                },
                PyroWaveFraming::Records,
                1,
                90_000,
                source_ns,
            )
            .unwrap();
        let first = &packets[0];
        assert_eq!(&first[4..8], &90_000u32.to_be_bytes());
        assert!(u16::from_le_bytes(first[33..35].try_into().unwrap()) >= 50);
        assert_eq!(&first[36..40], &[16, 0, 2, 0]);
        assert_eq!(&first[40..48], &(source_ns / 1_000).to_le_bytes());
        assert_eq!(&first[48..], &picture[..224]);
        assert_eq!(frame_timing(0, source_ns), (0, 0));
        assert_eq!(frame_timing(source_ns + 1, source_ns), (0, 0));
        assert_eq!(frame_timing(source_ns, source_ns), (1, source_ns / 1_000));
    }

    #[test]
    fn pyrowave_records_mark_shard_starts_before_parity_and_signal_critical_prefix() {
        let picture = pyrowave_records();
        let mut packetizer = pyrowave_packetizer();
        let packets = packetizer
            .packetize_pyrowave(
                &picture,
                &PyroWaveFrame {
                    critical_bytes: 232,
                    detail_fec_percentage: 0,
                    frame_wire_budget: 0,
                },
                PyroWaveFraming::Records,
                1,
                90_000,
                0,
            )
            .unwrap();
        assert_eq!(packets.len(), 4);
        assert_eq!(&packets[0][32..40], &[1, 0, 0, 2, 8, 0, 1, 0]);
        assert_eq!(packets[0][25] & 0x80, 0x80);
        assert_eq!(packets[3][25] & 0x80, 0x80);
        assert_eq!(&packets[0][40..], &picture[..232]);
        assert_eq!(&packets[3][32..40], &picture[232..]);

        let mut malformed = picture;
        malformed.truncate(237);
        assert_eq!(
            packetizer.packetize_pyrowave(
                &malformed,
                &PyroWaveFrame {
                    critical_bytes: 232,
                    detail_fec_percentage: 0,
                    frame_wire_budget: 0,
                },
                PyroWaveFraming::Records,
                2,
                90_001,
                0,
            ),
            Err(VideoError::InvalidPyroWave)
        );
    }

    fn wrapped_picture() -> (Vec<u8>, Vec<u8>, PyroWaveFrame) {
        let picture: Vec<u8> = (0..3600).map(|n| (n * 37) as u8).collect();
        let mut wrapped = 2u32.to_le_bytes().to_vec();
        for packet in picture.chunks(1800) {
            wrapped.extend_from_slice(&(packet.len() as u32).to_le_bytes());
            wrapped.extend_from_slice(packet);
        }
        (
            picture,
            wrapped,
            PyroWaveFrame {
                critical_bytes: 0,
                detail_fec_percentage: 0,
                frame_wire_budget: 0,
            },
        )
    }

    #[test]
    fn native_pyrowave_keeps_the_codec_bytes_and_rejects_malformed_packet_lists() {
        let (picture, wrapped, metadata) = wrapped_picture();
        let mut packetizer = pyrowave_packetizer();
        assert_eq!(native_picture(&wrapped).unwrap(), picture);
        for bad in [
            &wrapped[..3],
            &wrapped[..wrapped.len() - 1],
            &[0; 8],
            &[255; 16],
        ] {
            assert_eq!(native_picture(bad), Err(VideoError::InvalidPyroWave));
        }
        let mut trailing = wrapped.clone();
        trailing.push(0);
        assert!(native_picture(&trailing).is_err());
        let packets = packetizer
            .packetize_pyrowave_wire(&wrapped, &metadata, PyroWire::Native, 1, 90_000, 0)
            .unwrap();
        assert_eq!(&packets[0][40..], &picture[..232]);
        let packets = packetizer
            .packetize_pyrowave_wire(&wrapped, &metadata, PyroWire::Foundation, 2, 93_000, 0)
            .unwrap();
        assert_eq!(&packets[0][32..37], b"PYRF\x02");
        assert_eq!(packets.len(), 1 + 21 + 2);
        assert_eq!(&packets[1][96..], &picture[..176]);
    }

    #[test]
    #[ignore = "requires client codec fixtures and a Vulkan decoder"]
    fn pyrowave_streaming_decodes_packetized_codec_fixtures() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let dir =
            std::path::PathBuf::from(std::env::var_os("VIBESHINE_TEST_PYROWAVE_FRAMES").unwrap());
        for profile in 0..4 {
            let file = std::fs::read(dir.join(format!("picture{profile}"))).unwrap();
            let size = u32::from_be_bytes(file[..4].try_into().unwrap());
            let picture = &file[4..4 + size as usize];
            let wrapped = [&1u32.to_le_bytes()[..], &size.to_le_bytes(), picture].concat();
            let metadata = PyroWaveFrame {
                critical_bytes: 0,
                detail_fec_percentage: 0,
                frame_wire_budget: 0,
            };
            for (arg, wire) in [
                ("--native", PyroWire::Native),
                ("--records", PyroWire::Records),
                ("0", PyroWire::LengthPrefixed),
                ("--pyrf", PyroWire::Foundation),
            ] {
                if wire == PyroWire::Foundation && profile & 1 != 0 {
                    continue;
                }
                let input = if wire == PyroWire::Records {
                    picture
                } else {
                    &wrapped
                };
                let mut packets = pyrowave_packetizer()
                    .packetize_pyrowave_wire(input, &metadata, wire, 1, 90_000, 0)
                    .unwrap();
                if wire == PyroWire::Foundation {
                    packets.remove(3);
                }
                let mut child =
                    Command::new(std::env::var_os("VIBESHINE_TEST_PYROWAVE_ORACLE").unwrap())
                        .env("VIBESHINE_TEST_CODEC_PROFILE", profile.to_string())
                        .arg(arg)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .spawn()
                        .unwrap();
                child
                    .stdin
                    .take()
                    .unwrap()
                    .write_all(&packets.concat())
                    .unwrap();
                assert!(
                    child.wait().unwrap().success(),
                    "profile {profile}, {wire:?}"
                );
            }
        }
    }

    #[test]
    #[ignore = "requires the SDK receiver test executable"]
    fn pyrowave_streaming_receives_native_and_repairs_foundation_groups() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let (picture, wrapped, metadata) = wrapped_picture();
        for (arg, wire) in [
            ("--native", PyroWire::Native),
            ("--pyrf", PyroWire::Foundation),
        ] {
            let mut packets = pyrowave_packetizer()
                .packetize_pyrowave_wire(&wrapped, &metadata, wire, 1, 90_000, 0)
                .unwrap();
            if wire == PyroWire::Foundation {
                // Lose one packet per XOR group, including the short final shard.
                packets.remove(21);
                packets.remove(3);
            }
            let mut child =
                Command::new(std::env::var_os("VIBESHINE_TEST_PYROWAVE_ORACLE").unwrap())
                    .arg(arg)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(&packets.concat())
                .unwrap();
            let result = child.wait_with_output().unwrap();
            assert!(result.status.success(), "{arg}");
            assert_eq!(result.stdout, picture);
        }
    }

    #[test]
    fn pyrowave_length_prefixed_has_no_record_flags_or_critical_parity() {
        let mut packetizer = pyrowave_packetizer();
        let bytes = vec![0x55; 480];
        let metadata = PyroWaveFrame {
            critical_bytes: 0,
            detail_fec_percentage: 0,
            frame_wire_budget: 0,
        };
        let packets = packetizer
            .packetize_pyrowave(&bytes, &metadata, PyroWaveFraming::LengthPrefixed, 1, 10, 0)
            .unwrap();
        assert_eq!(packets.len(), 3);
        assert_eq!(&packets[0][38..40], &[0, 0]);
        assert!(packets.iter().all(|packet| packet[25] & 0x80 == 0));
        assert!(
            packets
                .iter()
                .all(|packet| u32::from_le_bytes(packet[28..32].try_into().unwrap()) & 0xff0 == 0)
        );
    }

    #[test]
    fn pyrowave_can_disable_critical_fec_without_changing_h264_validation() {
        let config = VideoConfig {
            packet_size: 256,
            fec_percentage: 0,
            min_parity_shards: 2,
            max_fec_blocks: 4,
            capture_timing: false,
        };
        assert!(matches!(
            VideoPacketizer::new(config),
            Err(VideoError::InvalidFec)
        ));
        let mut packetizer = VideoPacketizer::new_pyrowave(config).unwrap();
        let packets = packetizer
            .packetize_pyrowave(
                &pyrowave_records(),
                &PyroWaveFrame {
                    critical_bytes: 232,
                    detail_fec_percentage: 20,
                    frame_wire_budget: 100_000,
                },
                PyroWaveFraming::Records,
                1,
                90_000,
                0,
            )
            .unwrap();
        assert_eq!(packets.len(), 2);
        assert_eq!(&packets[0][38..40], &[1, 0]);
        assert!(
            packets
                .iter()
                .all(|packet| u32::from_le_bytes(packet[28..32].try_into().unwrap()) & 0xff0 == 0)
        );
    }

    #[test]
    #[ignore = "requires the PyroWave-capable Moonlight common-c oracle"]
    fn moonlight_recovers_a_lost_pyrowave_critical_packet() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let picture = pyrowave_records();
        let mut packets = pyrowave_packetizer()
            .packetize_pyrowave(
                &picture,
                &PyroWaveFrame {
                    critical_bytes: 232,
                    detail_fec_percentage: 0,
                    frame_wire_budget: 0,
                },
                PyroWaveFraming::Records,
                1,
                90_000,
                0,
            )
            .unwrap();
        packets.remove(0);
        let mut oracle = Command::new(std::env::var_os("VIBESHINE_TEST_PYROWAVE_ORACLE").unwrap())
            .arg("1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        oracle
            .stdin
            .take()
            .unwrap()
            .write_all(&packets.concat())
            .unwrap();
        let result = oracle.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, picture);
    }

    #[test]
    #[ignore = "requires the PyroWave-capable Moonlight common-c oracle"]
    fn moonlight_recovers_pyrowave_with_capture_timing() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        // With a 16-byte frame header the next record starts at offset 224,
        // exactly at the next 240-byte shard boundary.
        let mut records = vec![0, 0, 0, 0x80, 0, 0, 0, 0];
        records.extend_from_slice(&u32::MAX.to_le_bytes());
        records.extend_from_slice(&52u32.to_le_bytes());
        records.resize(224, 0);
        records.extend_from_slice(&0x0002_0000u32.to_le_bytes());
        records.extend_from_slice(&[1, 2, 3, 4]);
        let mut packetizer = pyrowave_packetizer();
        packetizer.config.capture_timing = true;
        let source_ns = capture_clock_ns().saturating_sub(5_000_000);
        assert!(source_ns >= 1_000);
        let mut packets = packetizer
            .packetize_pyrowave(
                &records,
                &PyroWaveFrame {
                    critical_bytes: 224,
                    detail_fec_percentage: 0,
                    frame_wire_budget: 0,
                },
                PyroWaveFraming::Records,
                1,
                90_000,
                source_ns,
            )
            .unwrap();
        assert_eq!(packets[0][25] & 0x80, 0x80);
        assert_eq!(packets[3][25] & 0x80, 0x80);
        packets.remove(0);
        let mut oracle = Command::new(std::env::var_os("VIBESHINE_TEST_PYROWAVE_ORACLE").unwrap())
            .arg("1")
            .arg((source_ns / 1_000).to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        oracle
            .stdin
            .take()
            .unwrap()
            .write_all(&packets.concat())
            .unwrap();
        let result = oracle.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, records);
    }

    #[test]
    #[ignore = "requires the PyroWave-capable Moonlight common-c oracle"]
    fn moonlight_reassembles_pyrowave_with_detail_loss_and_length_framing() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        fn recover(packets: &[Vec<u8>], critical: u8) -> Vec<u8> {
            let mut oracle =
                Command::new(std::env::var_os("VIBESHINE_TEST_PYROWAVE_ORACLE").unwrap())
                    .arg(critical.to_string())
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap();
            oracle
                .stdin
                .take()
                .unwrap()
                .write_all(&packets.concat())
                .unwrap();
            let result = oracle.wait_with_output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            result.stdout
        }
        let mut records = pyrowave_records();
        for _ in 0..300 {
            records.extend_from_slice(&0x0002_0000u32.to_le_bytes());
            records.extend_from_slice(&[1, 2, 3, 4]);
        }
        let mut packets = pyrowave_packetizer()
            .packetize_pyrowave(
                &records,
                &PyroWaveFrame {
                    critical_bytes: 232,
                    detail_fec_percentage: 20,
                    frame_wire_budget: 100_000,
                },
                PyroWaveFraming::Records,
                1,
                90_000,
                0,
            )
            .unwrap();
        // Lose one data shard from each protected FEC block.
        packets.remove(3);
        packets.remove(0);
        assert_eq!(recover(&packets, 1), records);

        let bytes: Vec<u8> = (0..=255).cycle().take(960).collect();
        let packets = pyrowave_packetizer()
            .packetize_pyrowave(
                &bytes,
                &PyroWaveFrame {
                    critical_bytes: 0,
                    detail_fec_percentage: 0,
                    frame_wire_budget: 0,
                },
                PyroWaveFraming::LengthPrefixed,
                1,
                90_000,
                0,
            )
            .unwrap();
        assert_eq!(recover(&packets, 0), bytes);
    }

    #[test]
    fn h264_keyframe_uses_rtp_timing_and_negotiated_fec() {
        let mut packetizer = VideoPacketizer::new(VideoConfig {
            packet_size: 256,
            fec_percentage: 20,
            min_parity_shards: 2,
            max_fec_blocks: 4,
            capture_timing: false,
        })
        .unwrap();
        let bare_idr = [0, 0, 1, 0x65, 0x88];
        assert_eq!(
            packetizer.packetize_standard(Codec::H264, &bare_idr, true, 1, 90_000, 0),
            Err(VideoError::InvalidAnnexB)
        );
        let mut picture = vec![0, 0, 0, 1, 0x67, 0x84, 0, 0, 0, 1, 0x68, 0x84];
        picture.extend([0, 0, 0, 1, 0x65]);
        picture.resize(245, 0x88);
        let packets = packetizer
            .packetize_standard(Codec::H264, &picture, true, 1, 90_000, 0)
            .unwrap();
        assert_eq!(packets.len(), 4);
        for (sequence, bytes) in packets.iter().enumerate() {
            assert_eq!(bytes.len(), 272);
            assert_eq!(
                u16::from_be_bytes(bytes[2..4].try_into().unwrap()),
                sequence as u16
            );
            assert_eq!(&bytes[4..8], &90_000u32.to_be_bytes());
            assert_eq!(&bytes[20..24], &1u32.to_le_bytes());
        }
        assert_eq!(&packets[0][32..40], &[1, 0, 0, 2, 13, 0, 0, 0]);
        assert_eq!(packets[0][24], 5);
        assert_eq!(packets[1][24], 3);
        assert_eq!(&packets[0][40..], &picture[..232]);
        assert_eq!(&packets[1][32..45], &picture[232..]);

        let source_ns = capture_clock_ns() - 5_000_000;
        let legacy = packetizer
            .packetize_standard(Codec::H264, &picture, true, 2, 91_500, source_ns)
            .unwrap();
        assert!(u16::from_le_bytes(legacy[0][33..35].try_into().unwrap()) >= 50);
        assert_eq!(&legacy[0][40..], &picture[..232]);

        packetizer.config.capture_timing = true;
        let timed = packetizer
            .packetize_standard(Codec::H264, &picture, true, 3, 93_000, source_ns)
            .unwrap();
        assert_eq!(&timed[0][4..8], &93_000u32.to_be_bytes());
        assert_eq!(&timed[0][36..38], &21u16.to_le_bytes());
        assert_eq!(&timed[0][40..48], &(source_ns / 1_000).to_le_bytes());
        assert_eq!(&timed[0][48..], &picture[..224]);
        assert_eq!(&timed[1][32..53], &picture[224..]);
    }

    #[test]
    #[ignore = "requires a Moonlight common-c oracle, FFmpeg and a real Annex B keyframe"]
    fn moonlight_recovers_a_lost_video_datagram_and_decoder_reconstructs_the_picture() {
        check_moonlight_reconstruction(Codec::H264, "H264", "h264", "--video");
    }

    #[test]
    #[ignore = "requires a Moonlight common-c oracle, FFmpeg and a real HEVC keyframe"]
    fn moonlight_recovers_a_lost_hevc_datagram_and_decoder_reconstructs_the_picture() {
        check_moonlight_reconstruction(Codec::Hevc, "HEVC", "hevc", "--video-hevc");
    }

    #[test]
    #[ignore = "requires a Moonlight common-c oracle, FFmpeg and a real AV1 keyframe"]
    fn moonlight_recovers_a_lost_av1_datagram_and_decoder_reconstructs_the_picture() {
        check_moonlight_reconstruction(Codec::Av1, "AV1", "obu", "--video-av1");
    }

    fn check_moonlight_reconstruction(
        codec: Codec,
        fixture: &str,
        format: &str,
        oracle_mode: &str,
    ) {
        use std::io::Write;
        use std::process::{Command, Output, Stdio};

        fn process(mut command: Command, data: &[u8]) -> Output {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(data).unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            output
        }

        fn decode_picture(bytes: &[u8], format: &str) -> Vec<u8> {
            let mut ffmpeg = Command::new("ffmpeg");
            ffmpeg.args([
                "-v",
                "error",
                "-xerror",
                "-f",
                format,
                "-i",
                "pipe:0",
                "-frames:v",
                "1",
                "-f",
                "rawvideo",
                "pipe:1",
            ]);
            let result = process(ffmpeg, bytes).stdout;
            assert!(!result.is_empty());
            result
        }

        let picture =
            std::fs::read(std::env::var_os(format!("VIBESHINE_TEST_MOONLIGHT_{fixture}")).unwrap())
                .unwrap();
        let mut packetizer = VideoPacketizer::new(VideoConfig {
            packet_size: 256,
            fec_percentage: 20,
            min_parity_shards: 2,
            max_fec_blocks: 4,
            capture_timing: false,
        })
        .unwrap();
        let mut packets = packetizer
            .packetize_standard(codec, &picture, true, 1, 90_000, 0)
            .unwrap();
        assert!(packets.len() > 4);
        packets.remove(1);
        let mut oracle = Command::new(std::env::var_os("VIBESHINE_TEST_MOONLIGHT_ORACLE").unwrap());
        oracle.arg(oracle_mode);
        let recovered = process(oracle, &packets.concat()).stdout;
        if codec == Codec::Av1 {
            assert_eq!(picture, recovered);
        }
        assert_eq!(
            decode_picture(&picture, format),
            decode_picture(&recovered, format)
        );
    }
}
