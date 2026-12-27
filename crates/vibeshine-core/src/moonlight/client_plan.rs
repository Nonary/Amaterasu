//! Compile a proposal on the request thread. The SDK never sees a key,
//! application command line, executable, working directory or host path.
use super::{
    compatibility::Fields,
    selection::{Role, Selection},
    *,
};
use client::{
    actions::Environment,
    stream::{Plan, Session},
};
use protocol::{DisplayMode, EncodingRate, Property};
use std::collections::BTreeSet;

/// Stored across the plugin call instead of retaining either a stream
/// registration lock, a channel guard or an owning reference to a game.
pub(super) struct Preview {
    pub facts: protocol::Launch,
    pub role: Role,
    pub monitor_resume: bool,
    pub replacement: Option<cancellation::Target>,
    source: Option<Weak<()>>,
}

impl Preview {
    pub fn new(client: &client::Client, selected: &Selection<'_>, fields: &Fields<'_>) -> Self {
        let profile = &client.profile;
        let app = selected
            .app
            .as_ref()
            .map_or_else(|| profile.desktop(), library::App::entry);
        let native = matches!(selected.role, Role::Remote(_));
        let facts = protocol::Launch {
            app,
            tile: selected.tile,
            attributes: profile
                .provider
                .as_ref()
                .filter(|_| !native)
                .map(|p| p.application_values(selected.app.as_ref().map(|a| &a.client_values)))
                .unwrap_or_default(),
            preferences: selected
                .app
                .as_ref()
                .map(|a| a.compatibility.preferences())
                .unwrap_or_default(),
            device: if native {
                Default::default()
            } else {
                profile.policy.preferences()
            },
            requested: selected
                .requested_display
                .unwrap_or_else(|| selected.mode.into()),
            virtual_display: selected.client_virtual,
            active: profile.active,
            hdr: fields.get("hdrMode").is_some_and(|s| s == "1"),
            local_audio: fields.get("localAudioPlayMode").is_some_and(|s| s == "1"),
            fields: if native {
                Default::default()
            } else {
                client.fields.clone()
            },
            context: if native {
                Default::default()
            } else {
                profile.context.clone()
            },
        };
        let source = if selected.role == Role::Resume {
            Some(Arc::downgrade(&selected.game.lifetime))
        } else {
            selected.source.clone()
        };
        Self {
            facts,
            source,
            role: selected.role,
            monitor_resume: selected.monitor_resume,
            replacement: selected.replacement.clone(),
        }
    }

    pub fn matches(&self, other: &Self) -> bool {
        self.replacement.is_none()
            && other.replacement.is_none()
            && self.role == other.role
            && self.monitor_resume == other.monitor_resume
            && self.facts == other.facts
            && match (&self.source, &other.source) {
                (Some(a), Some(b)) => Weak::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
    }
}

fn valid_display(mode: DisplayMode) -> bool {
    Mode {
        width: mode.width,
        height: mode.height,
        fps: mode.fps(),
    }
    .representable()
}

fn valid(plan: &protocol::Plan) -> bool {
    let mut variables = BTreeSet::new();
    plan.display.is_none_or(valid_display)
        && plan.virtual_refresh_millihz.is_none_or(|v| v != 0)
        && plan
            .unnamed_device
            .as_ref()
            .is_none_or(|v| v.len() <= 128 && !v.chars().any(char::is_control))
        && plan.scale_percent.is_none_or(|v| (1..=4096).contains(&v))
        && plan.rates.len() <= 32
        && plan.rates.iter().all(|rate| {
            (1..=4).contains(&rate.budget_multiplier)
                && (1..=rate.maximum_millihz).contains(&rate.minimum_millihz)
                && rate.maximum_millihz.checked_add(500).is_some()
                && match rate.encoding {
                    EncodingRate::Fixed(rate)
                    | EncodingRate::PreferAnnounced { otherwise: rate } => {
                        rate >= 500 && rate.checked_add(500).is_some()
                    }
                    EncodingRate::Announced => rate.minimum_millihz >= 500,
                }
        })
        && plan.variables.len() <= 64
        && plan.variables.iter().all(|v| {
            // Only a namespaced binding to an approved host property. Never
            // accept general process environment edits from an extension.
            let Some((prefix, suffix)) = v.name.split_once('_') else {
                return false;
            };
            (2..=32).contains(&prefix.len())
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                && v.name.len() <= 80
                && suffix.bytes().all(|b| b.is_ascii_uppercase() || b == b'_')
                && (suffix.starts_with("APP_") || suffix.starts_with("CLIENT_"))
                && (suffix == "APP_STATUS") == matches!(v.value, Property::AppStatus)
                && variables.insert(&v.name)
        })
}

/// A private monitor still uses the selected client's wire protocol.
/// The menu sees the same sanitized launch as before and retains the
/// display decision. Neither provider can enable the other's callbacks.
pub(super) fn monitor_plan(
    pairing: &Pairing,
    client: &client::Client,
    facts: &protocol::Launch,
    logger: &Logger,
) -> protocol::Plan {
    let media = if client.profile.active {
        let launch = protocol::Launch {
            device: client.profile.policy.preferences(),
            fields: client.fields.clone(),
            context: client.profile.context.clone(),
            ..facts.clone()
        };
        propose(&client.profile, &launch, logger)
    } else {
        protocol::Plan::default()
    };
    let display = pairing
        .protocol
        .session_menu()
        .and_then(|p| p.call(protocol::PLAN, facts))
        .filter(|p| {
            valid(p)
                && p.virtual_display == Some(true)
                && p.display == Some(facts.requested)
                && !p.actions
        })
        .unwrap_or_else(|| {
            let _ = logger.log_warning(
                "Remote Monitor preferences unavailable",
                "The provider did not confirm the requested private output",
                "Core keeps the requested mode and requires its own virtual display",
            );
            protocol::Plan {
                virtual_display: Some(true),
                ..Default::default()
            }
        });
    protocol::Plan {
        channels: media.channels,
        observe_stream: media.observe_stream,
        rates: media.rates,
        video: media.video,
        repair_from: media.repair_from,
        ..display
    }
}

pub(super) fn propose(
    profile: &client::Profile,
    facts: &protocol::Launch,
    logger: &Logger,
) -> protocol::Plan {
    if let Some(plan) = profile
        .provider
        .as_ref()
        .and_then(|p| p.call(protocol::PLAN, facts))
    {
        if valid(&plan) {
            return plan;
        }
        let _ = logger.log_warning(
            "Client launch settings ignored",
            "The proposed display, pacing or script settings exceed host limits",
            "The host uses the verified request and local application settings",
        );
    }
    protocol::Plan::default()
}

pub(super) struct EnvironmentFacts<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub hdr: bool,
    pub local_audio: bool,
}

pub(super) fn environment(
    plan: &protocol::Plan,
    facts: &protocol::Launch,
    device: EnvironmentFacts<'_>,
    fields: &Fields<'_>,
) -> Environment {
    let display = plan.display.unwrap_or(facts.requested);
    let rate = display.refresh_millihz;
    let numeric = |key: &str| {
        fields
            .get(key)
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0)
    };
    plan.variables
        .iter()
        .map(|v| {
            let value = match v.value {
                Property::AppId => facts.app.id.to_string(),
                Property::AppName => facts.app.name.clone(),
                Property::AppUuid => facts.app.uuid.clone(),
                Property::AppStatus => "STARTING".into(),
                Property::ClientId => device.id.into(),
                Property::ClientName if device.name.is_empty() => {
                    plan.unnamed_device.clone().unwrap_or_default()
                }
                Property::ClientName => device.name.into(),
                Property::Width => display.width.to_string(),
                Property::Height => display.height.to_string(),
                Property::FrameRate => format!("{}.{:03}", rate / 1000, rate % 1000),
                Property::RoundedFrameRate => display.fps().to_string(),
                Property::Hdr => device.hdr.to_string(),
                Property::GamepadMap => numeric("gcmap").to_string(),
                Property::HostAudio => device.local_audio.to_string(),
                Property::Optimize => (numeric("sops") == 1).to_string(),
                Property::AudioConfiguration => match numeric("surroundAudioInfo") & 0xffff {
                    6 => "5.1",
                    8 => "7.1",
                    _ => "2.0",
                }
                .into(),
                Property::Surround => fields
                    .get("surroundParams")
                    .filter(|s| s.len() <= 128 && s.bytes().all(|c| c.is_ascii_digit()))
                    .map(|s| s.to_string())
                    .unwrap_or_default(),
                Property::ScalePercent => plan.scale_percent.unwrap_or(100).to_string(),
            };
            (v.name.clone(), value)
        })
        .collect()
}

impl Sessions {
    #[cfg(all(test, windows))]
    pub(crate) fn configure_monitor_fixture(
        &self,
        session: &mut Session,
        facts: &protocol::Launch,
        plan: protocol::Plan,
    ) {
        self.configure_session(
            session,
            None,
            &Default::default(),
            facts,
            plan,
            (false, false),
        );
    }

    pub(super) fn configure_session(
        &self,
        session: &mut Session,
        app: Option<&mut library::App>,
        fields: &Fields<'_>,
        facts: &protocol::Launch,
        plan: protocol::Plan,
        playback: (bool, bool),
    ) {
        let profile = &session.client.profile;
        let (hdr, local_audio) = playback;
        session.environment = environment(
            &plan,
            facts,
            EnvironmentFacts {
                id: &session.client.uuid(),
                name: &session.client.name,
                hdr,
                local_audio,
            },
            fields,
        );
        session.rates = plan.rates;
        session.observe_stream = plan.observe_stream;
        if !plan.channels.is_empty()
            || plan.video != protocol::InitialVideo::default()
            || plan.repair_from.is_some()
        {
            let mut channels = if plan.channels.is_empty() {
                client::channels::Channels::default()
            } else {
                client::channels::Channels::compile(profile, plan.channels).unwrap_or_else(|| {
                    let _ = self.logger.log_warning(
                        "Client control channels unavailable",
                        "The proposed feature bindings are invalid, conflicting or inactive",
                        "The host starts the stream without the optional channels",
                    );
                    Default::default()
                })
            };
            channels.set_video(profile, plan.video, plan.repair_from.as_ref(), &self.logger);
            session.channels = Arc::new(channels);
        }
        if !profile.active && session.remote_monitor().is_none() {
            // Ordinary Moonlight has no extension plan. Keep the host's
            // application preference for both retained and hot-plugged pads.
            session.gamepad = facts.preferences.gamepad;
            return;
        }
        let policy = app.as_ref().map(|a| a.compatibility).unwrap_or_default();
        session.gamepad = plan.gamepad;
        let actions = plan.actions
            && !profile.view_only()
            && profile.provider.as_ref().is_some_and(|p| p.owns_actions());
        if plan.actions && !actions {
            let _ = self.logger.log_warning(
                "Launch actions skipped",
                if profile.view_only() {
                    "This connection requested view-only access"
                } else {
                    "The selected provider does not own host command bindings"
                },
                "The host starts the session without command hooks",
            );
        }
        session.client_commands = actions && !session.input_only && policy.allow_client_commands;
        session.terminate_on_pause = session.input_only || policy.terminate_on_pause;
        if actions && !session.terminate_on_pause {
            if !policy.exclude_global_state {
                session.state_commands.clone_from(&profile.state_commands);
            }
            if let Some(app) = &app {
                session.directory.clone_from(&app.directory);
                if let Some(commands) = &app.state_commands {
                    session.state_commands.extend_from_slice(commands);
                } else {
                    let _ = self.logger.log_warning(
                        "Application actions skipped",
                        "The transition list is invalid or requires elevation",
                        "The application can pause and resume without its optional commands",
                    );
                }
            }
        }
        if let Some(app) = app {
            app.environment = session.environment.clone();
        }
        session.plan = Some(Plan {
            #[cfg(any(test, not(target_os = "macos")))]
            display: plan.display.unwrap_or(facts.requested),
            #[cfg(any(windows, test))]
            virtual_display: plan.virtual_display.or(facts.virtual_display),
            #[cfg(any(test, not(target_os = "macos")))]
            virtual_refresh_millihz: plan.virtual_refresh_millihz,
            #[cfg(windows)]
            isolate: plan.isolate,
            #[cfg(windows)]
            identity: plan.identity,
            #[cfg(windows)]
            app: facts.app.clone(),
            #[cfg(windows)]
            unnamed_device: plan.unnamed_device.unwrap_or_else(|| "Display".into()),
        });
    }
}

#[cfg(test)]
#[test]
fn high_refresh_plans_survive_host_validation() {
    let display = vibeshine_apollo::parse_mode("5120x2160x239.76").unwrap();
    for active in [false, true] {
        let rates = vibeshine_apollo::Pacing {
            launch_millihz: display.refresh_millihz,
            active,
            limit_framerate: false,
        }
        .rules();
        assert!(!rates.is_empty());
        assert!(valid(&protocol::Plan {
            display: Some(display),
            rates,
            ..Default::default()
        }));
    }
}
