use super::{NalHeaders, VideoError, annex_b_units};
use std::borrow::Cow;

pub(super) fn prepare(bytes: &[u8]) -> Result<(Cow<'_, [u8]>, NalHeaders), VideoError> {
    let mut parameter_sets = 0;
    let mut picture = None;
    let mut compacted = None;
    let mut copy_from = 0;
    let mut omitted = 0;
    for (prefix, header, end) in annex_b_units(bytes)? {
        let [first, second, ..] = bytes[header..end] else {
            return Err(VideoError::InvalidAnnexB);
        };
        // The negotiated stream has one layer and a valid temporal_id_plus1.
        if first & 0x81 != 0 || second >> 3 != 0 || second & 7 == 0 {
            return Err(VideoError::InvalidAnnexB);
        }
        let kind = (first >> 1) & 63;
        let skip_to = match kind {
            // Moonlight skips AUD and prefix SEI while finding a picture.
            // Strip non-picture NALs that would interfere with recognition
            // of the IRAP in the first shard. HDR state and mastering data
            // travel on the encrypted control channel when capture has them.
            35..=37 | 39..=40 => end,
            38 if picture.is_none() => end,
            // Moonlight accepts both three- and four-byte start sequences.
            _ => prefix.max(header.saturating_sub(4)),
        };
        if skip_to > prefix {
            compacted
                .get_or_insert_with(|| Vec::with_capacity(bytes.len()))
                .extend_from_slice(&bytes[copy_from..prefix]);
            copy_from = skip_to;
            omitted += skip_to - prefix;
        }
        if skip_to == end {
            continue;
        }
        if end - header <= 2 {
            return Err(VideoError::InvalidAnnexB);
        }
        match kind {
            32..=34 if picture.is_none() && kind == 32 + parameter_sets => {
                parameter_sets += 1;
            }
            0..=9 | 16..=21 => {
                let idr = kind >= 16;
                if idr != (parameter_sets == 3) || (!idr && parameter_sets != 0) {
                    return Err(VideoError::InvalidAnnexB);
                }
                let headers = picture.get_or_insert(NalHeaders {
                    idr,
                    picture: header - omitted,
                });
                if headers.idr != idr {
                    return Err(VideoError::InvalidAnnexB);
                }
            }
            38 => (),
            _ => return Err(VideoError::InvalidAnnexB),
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
