//! Foundation puts one big-endian PYRF packet inside each NV payload.
//! No NV short header or outer parity is present. Block numbers exclude
//! the leading frame description and cover all data followed by XOR groups.
use super::{VideoError, VideoPacketizer, pyrowave_plan};

const HEADER: usize = 64;
const GROUP: usize = 16;

impl VideoPacketizer {
    pub(super) fn packetize_pyrf(
        &mut self,
        picture: &[u8],
        id: u32,
        timestamp: u32,
    ) -> Result<Vec<Vec<u8>>, VideoError> {
        if id == 0 || picture.is_empty() {
            return Err(VideoError::InvalidPyroWave);
        }
        let stride = self.payload_bytes;
        let width = stride - HEADER;
        let data = picture.len().div_ceil(width);
        let parity = data.div_ceil(GROUP);
        let total = data + parity;
        let plan = pyrowave_plan::plan(
            total + 1,
            0,
            0,
            0,
            0,
            0,
            self.config.packet_size,
            self.config.max_fec_blocks,
        )?;
        let mut frame = vec![0u8; (total + 1) * stride];
        for (index, packet) in frame.chunks_exact_mut(stride).enumerate() {
            packet[..5].copy_from_slice(b"PYRF\x02");
            packet[8..10].copy_from_slice(&(HEADER as u16).to_be_bytes());
            packet[12..16].copy_from_slice(&id.to_be_bytes());
            packet[16..20].copy_from_slice(&timestamp.to_be_bytes());
            // No optional metadata. Protected length equals codec length.
            for start in [20, 24] {
                packet[start..start + 4].copy_from_slice(&(picture.len() as u32).to_be_bytes());
            }
            packet[30] = 1;
            for (start, value) in [
                (32, data),
                (34, parity),
                (36, width),
                (42, total),
                (50, width),
            ] {
                packet[start..start + 2].copy_from_slice(&(value as u16).to_be_bytes());
            }
            if index == 0 {
                packet[6] = 1;
                continue;
            }
            let block = index - 1;
            let repair = block >= data;
            let group = if repair { block - data } else { block / GROUP };
            let members = GROUP.min(data - group * GROUP);
            packet[40..42].copy_from_slice(&(block as u16).to_be_bytes());
            packet[44..46].copy_from_slice(&(group as u16).to_be_bytes());
            packet[46] = members as u8;
            packet[47] = 1;
            if repair {
                packet[5] = 2;
                packet[6] = 8;
                packet[48] = members as u8;
                let start = group * GROUP * width;
                for part in picture[start..].chunks(width).take(members) {
                    for (out, byte) in packet[HEADER..].iter_mut().zip(part) {
                        *out ^= byte;
                    }
                }
            } else {
                packet[5] = 1;
                packet[6] = u8::from(block == 0) | (u8::from(block + 1 == data) << 1);
                packet[48] = (block % GROUP) as u8;
                let start = block * width;
                let part = &picture[start..picture.len().min(start + width)];
                packet[HEADER..HEADER + part.len()].copy_from_slice(part);
            }
        }
        self.packetize_pyrowave_blocks(&frame, &plan, &[], id, timestamp)
    }
}
