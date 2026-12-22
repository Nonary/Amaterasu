//! PyroWave's critical-prefix and optional detail FEC block planning.
//!
//! The receiver derives the parity count from the advertised percentage, so
//! every protected block must have an exactly representable parity count.
use super::VideoError;

const MAX_RS_SHARDS: usize = 255;
const MAX_DATA_SHARDS: usize = 1023;
const MAX_DETAIL_PERCENTAGE: u8 = 50;
// Includes the RTP extension, NV header and conservative IPv6/encryption wire
// overhead. This is the same packet allowance used by the encoder's budget.
const WIRE_OVERHEAD: usize = 134;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Block {
    pub(super) data_shards: usize,
    pub(super) parity_shards: usize,
    pub(super) percentage: u8,
}

fn protected(data: usize, requested: u8, minimum: u8) -> Option<Block> {
    if data == 0 || requested == 0 {
        return None;
    }
    for percentage in requested..=u8::MAX {
        let parity = (data * usize::from(percentage)).div_ceil(100);
        if parity >= usize::from(minimum) {
            return (data + parity <= MAX_RS_SHARDS).then_some(Block {
                data_shards: data,
                parity_shards: parity,
                percentage,
            });
        }
    }
    None
}

fn capacity(percentage: u8, minimum: u8) -> usize {
    (1..MAX_RS_SHARDS)
        .rev()
        .find(|&data| protected(data, percentage, minimum).is_some())
        .unwrap_or(0)
}

fn split_unprotected(
    shards: usize,
    slots: usize,
    blocks: &mut Vec<Block>,
) -> Result<(), VideoError> {
    if shards == 0 {
        return Ok(());
    }
    if slots == 0 || shards > slots * MAX_DATA_SHARDS {
        return Err(VideoError::TooManyPackets);
    }
    let count = shards.div_ceil(MAX_RS_SHARDS).min(slots);
    let per_block = shards.div_ceil(count);
    for i in 0..count {
        let data = if i + 1 == count {
            shards - per_block * (count - 1)
        } else {
            per_block
        };
        blocks.push(Block {
            data_shards: data,
            parity_shards: 0,
            percentage: 0,
        });
    }
    Ok(())
}

/// Plan data and parity in wire order, preserving the critical prefix and
/// limiting optional detail parity to unused bytes in this frame's allowance.
// These are independently negotiated transport geometry and per-frame limits.
#[allow(clippy::too_many_arguments)]
pub(super) fn plan(
    total: usize,
    critical: usize,
    critical_percentage: u8,
    min_parity: u8,
    detail_percentage: u8,
    frame_wire_budget: usize,
    packet_size: usize,
    max_blocks: u8,
) -> Result<Vec<Block>, VideoError> {
    if !(1..=4).contains(&max_blocks) {
        return Err(VideoError::InvalidBlockCount);
    }
    let slots = usize::from(max_blocks);
    if total == 0 || total > slots * MAX_DATA_SHARDS || critical > total {
        return Err(VideoError::TooManyPackets);
    }
    let mut blocks = Vec::with_capacity(slots);
    let Some(first) = protected(critical, critical_percentage, min_parity) else {
        split_unprotected(total, slots, &mut blocks)?;
        return Ok(blocks);
    };
    let fine = total - critical;
    if fine > (slots - 1) * MAX_DATA_SHARDS {
        split_unprotected(total, slots, &mut blocks)?;
        return Ok(blocks);
    }
    blocks.push(first);
    if fine == 0 {
        return Ok(blocks);
    }
    let detail_percentage = detail_percentage.min(MAX_DETAIL_PERCENTAGE);
    let packet_wire_bytes = packet_size
        .checked_add(WIRE_OVERHEAD)
        .ok_or(VideoError::TooManyPackets)?;
    let packet_budget = frame_wire_budget / packet_wire_bytes;
    let baseline = total
        .checked_add(first.parity_shards)
        .ok_or(VideoError::TooManyPackets)?;
    let mut budget = packet_budget
        .saturating_sub(baseline)
        .min((fine * usize::from(detail_percentage)).div_ceil(100));
    if detail_percentage == 0 || budget == 0 {
        split_unprotected(fine, slots - 1, &mut blocks)?;
        return Ok(blocks);
    }

    // Cover all detail, preferring the requested rate but accepting a lower
    // rate when that is enough to stay within both block and wire limits.
    for rate in (1..=detail_percentage).rev() {
        let cap = capacity(rate, min_parity);
        if cap == 0 {
            continue;
        }
        let count = fine.div_ceil(cap);
        if count > slots - 1 {
            continue;
        }
        let mut candidate = Vec::with_capacity(count);
        let mut parity = 0;
        for index in 0..count {
            let data = fine / count + usize::from(index < fine % count);
            let Some(block) = protected(data, rate, min_parity) else {
                candidate.clear();
                break;
            };
            parity += block.parity_shards;
            candidate.push(block);
        }
        if candidate.len() == count && parity <= budget {
            blocks.extend(candidate);
            return Ok(blocks);
        }
    }

    // Larger frames use spare parity to extend the first block, then protect
    // a detail prefix if all remaining shards can still fit available blocks.
    let base_parity = first.parity_shards;
    let leading_cap = total.min(capacity(critical_percentage, min_parity));
    while blocks[0].data_shards < leading_cap {
        let next = protected(blocks[0].data_shards + 1, critical_percentage, min_parity)
            .expect("capacity ensures a protected next block");
        if next.parity_shards.saturating_sub(base_parity) > budget {
            break;
        }
        blocks[0] = next;
    }
    budget -= blocks[0].parity_shards - base_parity;
    let mut remaining = total - blocks[0].data_shards;
    let cap = capacity(detail_percentage, min_parity);
    while remaining > 0 && blocks.len() < slots && cap > 0 {
        let mut data = remaining.min(cap);
        while data > 0
            && protected(data, detail_percentage, min_parity)
                .is_none_or(|block| block.parity_shards > budget)
        {
            data -= 1;
        }
        let slots_after = slots - blocks.len() - 1;
        if data == 0 || remaining - data > slots_after * MAX_DATA_SHARDS {
            break;
        }
        let block = protected(data, detail_percentage, min_parity).expect("checked above");
        budget -= block.parity_shards;
        remaining -= data;
        blocks.push(block);
    }
    split_unprotected(remaining, slots - blocks.len(), &mut blocks)?;
    Ok(blocks)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_plan(
        total: usize,
        critical: usize,
        rate: u8,
        detail: u8,
        budget_packets: usize,
    ) -> Vec<Block> {
        plan(
            total,
            critical,
            rate,
            2,
            detail,
            budget_packets * (1392 + WIRE_OVERHEAD),
            1392,
            4,
        )
        .unwrap()
    }

    #[test]
    fn critical_prefix_and_fallback_match_reference() {
        let p = make_plan(400, 21, 20, 0, 0);
        assert_eq!(
            p,
            vec![
                Block {
                    data_shards: 21,
                    parity_shards: 5,
                    percentage: 20
                },
                Block {
                    data_shards: 190,
                    parity_shards: 0,
                    percentage: 0
                },
                Block {
                    data_shards: 189,
                    parity_shards: 0,
                    percentage: 0
                }
            ]
        );
        let fallback = make_plan(400, 230, 20, 0, 0);
        assert_eq!(
            fallback
                .iter()
                .map(|b| (b.data_shards, b.parity_shards))
                .collect::<Vec<_>>(),
            vec![(200, 0), (200, 0)]
        );
        assert_eq!(make_plan(3900, 0, 20, 0, 0).len(), 4);
        assert!(plan(4093, 0, 20, 2, 0, 0, 1392, 4).is_err());
    }

    #[test]
    fn detail_fec_cannot_spend_more_than_unused_wire_allowance() {
        let full = make_plan(400, 21, 20, 20, 400 + 5 + 100);
        assert_eq!(full.len(), 3);
        assert!(full.iter().all(|b| b.percentage == 20));
        let tight = make_plan(400, 21, 20, 20, 400 + 5 + 4);
        assert_eq!(
            tight.iter().map(|b| b.percentage).collect::<Vec<_>>(),
            vec![20, 1, 1]
        );
        assert_eq!(tight.iter().map(|b| b.parity_shards).sum::<usize>(), 9);
        let baseline = make_plan(400, 21, 20, 20, 400 + 5);
        assert!(baseline[1..].iter().all(|b| b.parity_shards == 0));
        let large = make_plan(3000, 30, 20, 20, 3000 + 6 + 100);
        assert_eq!(large.len(), 4);
        assert!(large[0].data_shards > 30);
        assert_eq!(large.last().unwrap().percentage, 0);
    }

    #[test]
    fn varied_plans_fit_the_packet_and_parity_allowance() {
        let mut seed = 0x91a2_b3c4_u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed as usize
        };
        for _ in 0..300 {
            let total = 1 + next() % 3000;
            let critical = (1 + next() % 255).min(total);
            let critical_rate = (1 + next() % 255) as u8;
            let minimum = (2 + next() % 8) as u8;
            let detail = (1 + next() % 75) as u8;
            let extra = next() % 100;
            let base = plan(total, critical, critical_rate, minimum, 0, 0, 1392, 4).unwrap();
            let base_parity: usize = base.iter().map(|b| b.parity_shards).sum();
            let packets = total + base_parity + extra;
            let result = plan(
                total,
                critical,
                critical_rate,
                minimum,
                detail,
                packets * (1392 + WIRE_OVERHEAD),
                1392,
                4,
            )
            .unwrap();
            assert!(result.len() <= 4);
            assert_eq!(result.iter().map(|b| b.data_shards).sum::<usize>(), total);
            let parity: usize = result.iter().map(|b| b.parity_shards).sum();
            assert!(parity >= base_parity && parity <= base_parity + extra);
            for block in result {
                assert!((1..=MAX_DATA_SHARDS).contains(&block.data_shards));
                assert!(
                    block.percentage == 0
                        || block.data_shards + block.parity_shards <= MAX_RS_SHARDS
                );
            }
        }
    }

    #[test]
    fn advertised_percentage_always_reconstructs_actual_parity() {
        for total in [1, 21, 200, 400, 606, 3000] {
            for critical in [0, 1, 21, 230].into_iter().filter(|&n| n <= total) {
                for min in [2, 4, 8] {
                    let Ok(blocks) = plan(total, critical, 20, min, 50, 100_000_000, 1392, 4)
                    else {
                        continue;
                    };
                    assert_eq!(blocks.iter().map(|b| b.data_shards).sum::<usize>(), total);
                    for b in blocks {
                        assert!(b.data_shards <= MAX_DATA_SHARDS);
                        assert_eq!(
                            b.parity_shards,
                            (b.data_shards * usize::from(b.percentage)).div_ceil(100)
                        );
                        assert!(
                            b.parity_shards == 0
                                || b.data_shards + b.parity_shards <= MAX_RS_SHARDS
                        );
                    }
                }
            }
        }
    }
}
