//! Optional, per-connection scheduler for already authorized changes.
//! Yield to mandatory traffic and never resubmit an accepted encoder call.
use super::*;
use crate::client::tuning::Request;
use vibeshine_sdk::{client::Adjustment, outcome::Completion, stream::ProviderResult};

use vibeshine_sdk::client::{FrameSent, SentDatagram};

// Only the in-flight picture is retained. Dropping an incomplete batch
// drops its notification too, including on retry expiry.
pub(super) struct Notice {
    epoch: u32,
    frame: FrameSent,
    origin: Option<Instant>,
    keyframe: bool,
    packets: Vec<SentDatagram>,
}

fn sequence(packet: &[u8]) -> Option<u16> {
    Some(u16::from_be_bytes(packet.get(2..4)?.try_into().ok()?))
}

impl Notice {
    pub(super) fn new(
        ctx: &Context<'_>,
        index: u32,
        rtp_timestamp: u32,
        keyframe: bool,
        packets: &[Vec<u8>],
    ) -> Option<Self> {
        let (epoch, origin) = ctx.hooks.client.as_ref()?.observe_picture(ctx.logger)?;
        Some(Self {
            epoch,
            frame: FrameSent {
                index,
                rtp_timestamp,
                first_sequence: sequence(packets.first()?)?,
                last_sequence: sequence(packets.last()?)?,
            },
            origin,
            keyframe,
            packets: Vec::with_capacity(if origin.is_some() { packets.len() } else { 0 }),
        })
    }

    // No plugin code, clock reads or allocations for ordinary sends.
    pub(super) fn send(
        notice: &mut Option<Self>,
        packet: &[u8],
        send: impl FnOnce() -> io::Result<usize>,
    ) -> io::Result<usize> {
        let Some(Self {
            origin: Some(origin),
            packets,
            keyframe,
            ..
        }) = notice
        else {
            return send();
        };
        let begin = origin.elapsed();
        let result = send();
        let end = origin.elapsed();
        // Failed attempts remain the pacer's responsibility. A missing or
        // malformed row invalidates the sample on the action thread.
        if matches!(result, Ok(n) if n == packet.len())
            && let Some(sequence) = sequence(packet)
            && let Some(repair) = crate::moonlight::video::fec::is_repair(packet)
            && let Ok(udp_bytes) = u16::try_from(packet.len())
            && let Ok(begin_ns) = u64::try_from(begin.as_nanos())
            && let Ok(end_ns) = u64::try_from(end.as_nanos())
        {
            packets.push(SentDatagram {
                sequence,
                udp_bytes,
                repair,
                keyframe: *keyframe,
                begin_ns,
                end_ns,
            });
        }
        result
    }

    pub(super) fn submitted(self, ctx: &Context<'_>) {
        if let Some(session) = &ctx.hooks.client {
            session.frame_sent(
                ctx.pairing,
                self.epoch,
                self.frame,
                self.packets,
                ctx.logger,
            );
        }
    }
}

type Receipt = Pending<Completion<ProviderResult<Option<u64>>>>;

#[derive(Default)]
pub(super) struct Live {
    waiting: Option<Request>,
    sent: Option<(Request, Receipt)>,
}

impl Live {
    pub(super) fn poll(
        &mut self,
        ctx: &Context<'_>,
        packetizer: &mut VideoPacketizer,
        video: &mut VideoOutput,
        idle: impl FnOnce() -> bool,
        submit: impl FnOnce(u64) -> Result<Receipt, LayerError>,
    ) {
        let Some(session) = &ctx.hooks.client else {
            return;
        };
        let failed = |request, why| {
            session.tuning.complete(request, None);
            ctx.warn(
                why,
                "The host reports no confirmed adjustment and continues streaming",
            );
        };
        if let Some((request, receipt)) = self.sent.take() {
            if let Some(result) = receipt.try_wait() {
                match result {
                    Ok(Completion {
                        result: Ok(Some(rate)),
                        decision,
                    }) if decision.check_result(true).is_ok() => {
                        if let Some(wire) = &mut video.wire {
                            wire.video_bps = rate;
                        }
                        session
                            .tuning
                            .complete(request, Some(Adjustment::Bitrate(rate)));
                    }
                    _ => failed(request, "The encoder did not confirm the new bitrate"),
                }
            } else {
                self.sent = Some((request, receipt));
            }
            return;
        }
        let Some(request) = self.waiting.take().or_else(|| session.tuning.take()) else {
            return;
        };
        if !session.live()
            || request.epoch != session.channels.epoch()
            || request.deadline <= Instant::now()
        {
            failed(
                request,
                "The stream changed or the pending adjustment expired",
            );
            return;
        }
        match request.adjustment {
            Adjustment::Fec(percent) => {
                if video.wire.is_none() && packetizer.adjust_parity(percent).is_ok() {
                    session
                        .tuning
                        .complete(request, Some(Adjustment::Fec(percent)));
                } else {
                    failed(
                        request,
                        "This packetizer cannot apply the requested parity target",
                    );
                }
            }
            Adjustment::Bitrate(_) if !idle() => self.waiting = Some(request),
            Adjustment::Bitrate(bps) => match submit(bps) {
                Ok(receipt) => self.sent = Some((request, receipt)),
                Err(LayerError::Busy(_)) => self.waiting = Some(request),
                Err(_) => failed(request, "The encoder queue is unavailable"),
            },
        }
    }
}

pub(super) fn observe(ctx: &Context<'_>, config: Config, effective_hdr: bool) {
    if let Some(session) = &ctx.hooks.client {
        let _ = session.video.set(vibeshine_sdk::client::LiveVideo {
            hdr: effective_hdr,
            format: vibeshine_sdk::client::StreamFormat {
                mode: config.mode.into(),
                encoding_millihz: config.encoding_millihz.unwrap_or(config.mode.fps * 1000),
                codec: config.video.codec,
                bit_depth: config.video.bit_depth,
                chroma: config.video.chroma,
            },
        });
    }
}
