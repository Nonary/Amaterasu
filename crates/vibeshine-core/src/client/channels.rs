//! Per-connection channel negotiation. Compile a bounded plan off the hot
//! path. RTSP evaluates predicates locally. Only an authenticated, live
//! connection can deliver an output from its own selected protocol.
use super::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use vibeshine_sdk::client::{Attribute, Channel, Scope, Source, Target};
use vibeshine_sdk::interfaces::Requirement;

#[derive(Default)]
pub(crate) struct Channels {
    video: sdk::InitialVideo,
    /// Index into `numbers`, resolved once against this provider's channel.
    repair_from: Option<usize>,
    declared: Vec<Channel>,
    active: AtomicU32,
    numbers: Vec<(u32, String, AtomicU32)>,
    pub(super) timers: Vec<Timer>,
    pending: Mutex<VecDeque<Packet>>,
    epoch: AtomicU32,
}

/// Immutable route and one outstanding slot per authorized interval.
/// Deadlines are local to the transport. A policy update advances the
/// epoch and allows the next tick to check the new grants.
pub(super) struct Timer {
    pub source: Source,
    pub period: u64,
    pub slot: Slot,
}

#[derive(Default)]
pub(super) struct Slot {
    pub pending: AtomicBool,
    pub warned: AtomicBool,
    pub denied_epoch: AtomicU64,
}

pub(crate) struct Packet {
    pub kind: u16,
    pub body: Vec<u8>,
    pub delivery: sdk::ControlDelivery,
    epoch: u32,
}

fn valid_key(name: &str) -> bool {
    let key = name.to_ascii_lowercase();
    name.starts_with("x-")
        && (3..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"[]-_.".contains(&b))
        && !key.starts_with("x-nv-")
        && !matches!(
            key.as_str(),
            "x-ss-general.featureflags" | "x-ml-general.featureflags" | "x-ml-video.capturetiming"
        )
        && !key.starts_with("x-ss-pyrowave.")
        && !key.starts_with("x-ss-video[0].pyrowave")
        && key != "x-ss-video[0].chromasamplingtype"
        && key != "x-ml-video.configuredbitratekbps"
        && key != "x-ss-video.capturetiming"
        && !key.contains("encrypt")
        && !key.contains("keyid")
        && ![
            "secret",
            "token",
            "passphrase",
            "password",
            "credential",
            "certificate",
            "challenge",
            "rikey",
            "authorization",
            "privatekey",
            "otp",
        ]
        .iter()
        .any(|word| key.contains(word))
}

fn valid_attr(a: &Attribute) -> bool {
    valid_key(&a.key)
        && !a.value.is_empty()
        && a.value.len() <= 512
        && a.value.bytes().all(|b| b.is_ascii_graphic())
}

impl Channels {
    pub(crate) fn compile(profile: &Profile, declared: Vec<Channel>) -> Option<Self> {
        let p = profile.provider.as_ref().filter(|_| profile.active)?;
        let mut names = BTreeSet::new();
        let mut offers = BTreeSet::new();
        let mut outputs = BTreeSet::new();
        // Leave room for the codec, audio and transport lines in the RTSP envelope.
        let offer_bytes = declared
            .iter()
            .filter_map(|c| c.offer.as_ref())
            .map(|a| a.key.len() + a.value.len() + 5)
            .sum::<usize>();
        if declared.len() > 32
            || offer_bytes > 8192
            || !declared.iter().all(|c| {
                Requirement::new(&c.name, 1, 0).validate().is_ok()
                    && names.insert(&c.name)
                    && c.offer
                        .as_ref()
                        .is_none_or(|a| valid_attr(a) && offers.insert(a.key.to_ascii_lowercase()))
                    && c.require.len() <= 8
                    && c.require.iter().all(|r| {
                        // The peer's public feature word is read-only. Never
                        // let a provider replace the host's transport offer.
                        match r {
                            sdk::Agreement::AllBits(a) => {
                                (valid_attr(a) || a.key == "x-ml-general.featureFlags")
                                    && a.value.len() <= 10
                                    && r.matches(&a.value)
                            }
                            sdk::Agreement::Exact(a) => valid_attr(a),
                            sdk::Agreement::Unsigned { key, min, max } => {
                                valid_key(key) && min <= max
                            }
                            sdk::Agreement::Token(a) => {
                                valid_attr(a)
                                    && !a.value.contains([',', ';'])
                                    && !a.value.starts_with('=')
                            }
                        }
                    })
                    && c.outputs.len() <= 16
                    && c.outputs.iter().all(|out| {
                        (0x3000..=0xefff).contains(&out.kind)
                            && !matches!(out.kind, 0x5500..=0x5503 | 0x5511 | 0x5601)
                            && outputs.insert((&c.name, &out.operation, out.kind))
                            && match out.delivery {
                                sdk::ControlDelivery::Unsequenced => out.max_body <= 1024,
                                sdk::ControlDelivery::Sequenced(lane)
                                | sdk::ControlDelivery::Reliable(lane) => {
                                    (1..=47).contains(&lane) && out.max_body <= sdk::MAX_PACKET
                                }
                            }
                            && p.manifest.routes.iter().any(|r| {
                                r.operation == out.operation
                                    && r.scope == Scope::Connected
                                    && match r.target {
                                        Target::Packet { max_reply } => {
                                            !c.require.is_empty() && out.max_body <= max_reply
                                        }
                                        _ => out.max_body <= sdk::MAX_INLINE,
                                    }
                                    && match &r.source {
                                        Source::Interval { channel, .. } => {
                                            channel == &c.name
                                                && !c.require.is_empty()
                                                && matches!(
                                                    r.target,
                                                    Target::Handler | Target::Packet { .. }
                                                )
                                        }
                                        Source::Negotiated { channel, .. } => {
                                            channel == &c.name
                                                && matches!(
                                                    r.target,
                                                    Target::Handler | Target::Packet { .. }
                                                )
                                        }
                                        s => {
                                            s.path().is_some()
                                                && matches!(r.target, Target::Handler)
                                        }
                                    }
                            })
                    })
            })
        {
            return None;
        }
        let mut numbers = Vec::new();
        for (i, c) in declared.iter().enumerate() {
            for req in &c.require {
                if let sdk::Agreement::Unsigned { key, .. } = req {
                    if numbers.len() >= 32 {
                        return None;
                    }
                    numbers.push((1u32 << i, key.clone(), AtomicU32::new(0)));
                }
            }
        }
        let timers = p
            .manifest
            .routes
            .iter()
            .filter_map(|route| {
                let Source::Interval {
                    channel,
                    milliseconds,
                } = &route.source
                else {
                    return None;
                };
                (profile.allowed_routes.contains(&route.operation)
                    && declared
                        .iter()
                        .any(|c| c.name == *channel && !c.require.is_empty()))
                .then(|| Timer {
                    source: route.source.clone(),
                    period: u64::from(*milliseconds),
                    slot: Slot::default(),
                })
            })
            .collect();
        Some(Self {
            declared,
            numbers,
            timers,
            ..Default::default()
        })
    }

    pub(crate) fn set_video(
        &mut self,
        profile: &Profile,
        mut video: sdk::InitialVideo,
        repair_from: Option<&sdk::NegotiatedValue>,
        logger: &Logger,
    ) {
        if video == sdk::InitialVideo::default() && repair_from.is_none() {
            return;
        }
        let warn = |reason| {
            let _ = logger.log_warning(
                "Initial video preference omitted",
                reason,
                "The host keeps the negotiated value for the affected setting",
            );
        };
        if !profile.active || !profile.allowed_routes.contains(sdk::operations::VIDEO_PLAN) {
            warn("This connection has no grant for video preferences");
            return;
        }
        if video
            .ceiling_kbps
            .is_some_and(|v| !(128..=100_000).contains(&v))
        {
            warn("The proposed ceiling exceeds the standard video rate range");
            video.ceiling_kbps = None;
        }
        if video.repair_percent.is_some_and(|v| !(5..=50).contains(&v)) {
            warn("The proposed parity percentage exceeds the supported range");
            video.repair_percent = None;
        }
        if let Some(binding) = repair_from {
            self.repair_from = self.numbers.iter().position(|(channel, key, _)| {
                self.declared[channel.trailing_zeros() as usize].name == binding.channel
                    && *key == binding.key
            });
            if self.repair_from.is_none() {
                let _ = logger.log_warning(
                    "Negotiated parity preference omitted",
                    "The launch channel does not declare this unsigned input",
                    "The host uses the fixed preference or the standard repair setting",
                );
            }
        }
        self.video = video;
    }

    pub(crate) fn video(
        &self,
        standard: bool,
        attrs: &BTreeMap<&str, Option<&str>>,
        logger: &Logger,
    ) -> sdk::InitialVideo {
        let repair = self
            .repair_from
            .map(|index| &self.numbers[index])
            .filter(|(_, key, _)| attrs.contains_key(key.as_str()));
        if (self.video != sdk::InitialVideo::default() || repair.is_some())
            && (!standard || self.epoch() != 0)
        {
            let _ = logger.log_warning(
                "Initial video preferences skipped",
                if standard {
                    "Device policy changed after launch"
                } else {
                    "The selected codec requires its own bandwidth and repair policy"
                },
                "The host continues with the negotiated settings",
            );
            return sdk::InitialVideo::default();
        }
        let mut video = self.video;
        if let Some((channel, _, slot)) = repair {
            let accepted = self.active.load(Ordering::Acquire) & channel != 0;
            let value = slot.load(Ordering::Relaxed);
            if accepted && (5..=50).contains(&value) {
                video.repair_percent = Some(value as u8);
            } else {
                let _ = logger.log_warning(
                    "Negotiated parity preference omitted",
                    if accepted {
                        "The requested parity percentage exceeds the supported range"
                    } else {
                        "The declared channel did not negotiate a unique matching input"
                    },
                    "The host uses the fixed preference or the standard repair setting",
                );
            }
        }
        video
    }

    pub(crate) fn describe(&self, sdp: &mut String) {
        for offer in self.declared.iter().filter_map(|c| c.offer.as_ref()) {
            sdp.push_str("a=");
            sdp.push_str(&offer.key);
            sdp.push(':');
            sdp.push_str(&offer.value);
            sdp.push_str("\r\n");
        }
    }

    pub(crate) fn accept(&self, attrs: &BTreeMap<&str, Option<&str>>, pcm: bool, logger: &Logger) {
        let mut mask = 0;
        'channel: for (i, c) in self.declared.iter().enumerate() {
            for require in &c.require {
                match attrs.get(require.key()) {
                    Some(Some(v)) if require.matches(v) => {}
                    Some(None) => {
                        let _ = logger.log_warning(
                            "Optional control channel omitted",
                            "The client repeated a negotiated attribute",
                            "The host ignores this channel and continues the stream",
                        );
                        continue 'channel;
                    }
                    _ => continue 'channel,
                }
            }
            if pcm && c.outputs.iter().any(|out| out.delivery.lane() == 8) {
                let _=logger.log_warning(
                    "Optional channel omitted",
                    "Waveform feedback already occupies this transport channel",
                    "The host keeps the controller output and omits the conflicting client extension",
                );
                continue;
            }
            mask |= 1 << i;
        }
        // ANNOUNCE is committed before PLAY, with no provider call or
        // allocation. Unmatched fields remain inaccessible behind the mask.
        for (channel, key, slot) in &self.numbers {
            if mask & channel != 0
                && let Some(Some(value)) = attrs.get(key.as_str())
                && let Ok(value) = value.parse::<u32>()
            {
                slot.store(value, Ordering::Relaxed);
            }
        }
        self.active.store(mask, Ordering::Release);
    }

    pub(crate) fn numbers(&self) -> BTreeMap<String, u32> {
        let mask = self.active.load(Ordering::Acquire);
        self.numbers
            .iter()
            .filter(|(channel, _, _)| mask & channel != 0)
            .map(|(_, key, value)| (key.clone(), value.load(Ordering::Relaxed)))
            .collect()
    }

    fn enabled(&self) -> impl Iterator<Item = &Channel> {
        let mask = self.active.load(Ordering::Acquire);
        self.declared
            .iter()
            .enumerate()
            .filter_map(move |(i, c)| (mask & (1 << i) != 0).then_some(c))
    }

    pub(super) fn allows(&self, name: &str) -> bool {
        self.enabled().any(|c| c.name == name)
    }

    pub(super) fn names(&self) -> Vec<String> {
        self.enabled().map(|c| c.name.clone()).collect()
    }

    pub(super) fn enqueue(
        &self,
        operation: &str,
        name: &str,
        kind: u16,
        body: Vec<u8>,
        epoch: u32,
    ) -> Option<()> {
        let out = self
            .enabled()
            .find(|c| c.name == name)?
            .outputs
            .iter()
            .find(|o| o.kind == kind && operation == o.operation && body.len() <= o.max_body)?;
        let mut pending = self.pending.try_lock().ok()?;
        if pending.len() >= 8 || epoch != self.epoch() {
            return None;
        }
        pending.push_back(Packet {
            kind,
            body,
            delivery: out.delivery,
            epoch,
        });
        Some(())
    }

    pub(super) fn invalidate(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }
    pub(crate) fn epoch(&self) -> u32 {
        self.epoch.load(Ordering::Acquire)
    }
    pub(crate) fn next(&self, logger: &Logger) -> Option<Packet> {
        if self.active.load(Ordering::Acquire) == 0 {
            return None;
        }
        let packet = self.pending.try_lock().ok()?.pop_front()?;
        if packet.epoch != self.epoch() {
            let _ = logger.log_warning(
                "Client reply discarded",
                "Access changed after this action was queued",
                "The host skips the outdated message and keeps the stream",
            );
            return None;
        }
        Some(packet)
    }
}

use vibeshine_sdk::{
    lifecycle::ProviderContext,
    logging::{FailureAction, Warning},
    outcome::Decision,
    session::{Phase, SessionEvent, SessionHooks, StreamInfo, StreamPlan},
    stream::ProviderResult,
};

/// Scoped to one selected protocol. Uses the normal session listener mailbox,
/// deadline, merge order and teardown. No callback is made by the media loop.
pub(super) struct Listener {
    pub provider: Arc<Installed>,
    pub connection: String,
    pub channels: Arc<Channels>,
    pub context: Values,
}

impl Listener {
    fn notify(&self, event: SessionEvent, decision: &mut Decision) -> StreamPlan {
        if self.provider.settings().is_ok_and(|s| s.enabled)
            && let Some(reply) = self.provider.reported(
                sdk::STREAM,
                &sdk::StreamUpdate {
                    event,
                    connection: self.connection.clone(),
                    context: self.context.clone(),
                    channels: self.channels.names(),
                    negotiated: self.channels.numbers(),
                },
            )
        {
            *decision = reply.decision;
            return reply.result;
        }
        *decision = Decision::explained(
            &self.provider.logger,
            Warning::new(
                "Stream callback unavailable",
                "The selected provider was disabled or did not confirm the event",
                "The host keeps other stream settings and continues the session lifecycle",
            )
            .for_operation("client.stream", FailureAction::Degrade),
        );
        StreamPlan::default()
    }
}

impl SessionHooks for Listener {
    fn prepare(
        &mut self,
        stream: &StreamInfo,
        _: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<StreamPlan> {
        Ok(self.notify(
            SessionEvent {
                stream: *stream,
                phase: Phase::Preparing,
            },
            d,
        ))
    }

    fn event(
        &mut self,
        event: &SessionEvent,
        _: &ProviderContext,
        d: &mut Decision,
    ) -> ProviderResult<()> {
        // The shared mailbox also sends Preparing to pure observers. Never
        // replay the provider's prepare operation on the same generation.
        if event.phase == Phase::Preparing {
            return d.fulfill(Ok(()));
        }
        if self.notify(*event, d) != StreamPlan::default() {
            *d = Decision::explained(
                &self.provider.logger,
                Warning::new(
                    "Late stream preferences ignored",
                    "Negotiation already completed",
                    "The host keeps the accepted settings for this generation",
                )
                .for_operation("client.stream", FailureAction::Degrade),
            );
        }
        Ok(())
    }
}
