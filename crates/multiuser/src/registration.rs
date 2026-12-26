//! Trusted distribution choices. The host grants resources and enforces
//! reservations. Only this plugin knows the desktop protocol and policy.
use super::MODULE_ID;
use vibeshine_sdk::{
    session::{ClientFeature, ExclusiveLaunch},
    settings::{Field, FieldKind, Schema},
};

pub fn suggestion(capability: fn() -> Option<&'static str>) -> ClientFeature {
    ClientFeature {
        provider: MODULE_ID,
        feature: "multiseat",
        client: "core.multiseat",
        version: 1,
        capability,
        exclusive: Some(ExclusiveLaunch {
            namespace: "seat-v1",
            selector: "pairedSeatV1",
        }),
    }
}

/// A managed profile owns application processes on the console. It has
/// no Windows desktop of its own. Publish status only, never an exclusive
/// selector that could send an isolated launch or resume to the console.
pub fn local_status() -> ClientFeature {
    ClientFeature {
        feature: "multiseat-local",
        version: 2,
        capability: || Some("console-only"),
        exclusive: None,
        ..suggestion(|| Some("console"))
    }
}

/// Distinct from v2 local multiplexing. Only a verified device binding
/// with the external desktop controller installed can receive this status.
pub fn managed_status() -> ClientFeature {
    ClientFeature {
        feature: "multiseat-managed",
        exclusive: None,
        ..suggestion(|| None)
    }
}

const BUDGET: &str = "multiuser_gpu_budget";
const BORROW: &str = "multiuser_gpu_borrow";

pub fn settings() -> Result<Schema, vibeshine_sdk::settings::Error> {
    Schema::from_fields("Multiseat", [
        Field::new(BUDGET, "Player GPU budget (%)", FieldKind::Number {
            default: 60., min: Some(10.), max: Some(100.), step: Some(1.),
        }).with_description("Charge private XInput players for their own account’s GPU work on this desktop. Remote desktops use their session’s work. Requires the Amaterasu ReShade add-on and an active frame limiter. The FPS limit sets the ceiling."),
        Field::new(BORROW, "Borrow unused GPU capacity", FieldKind::Boolean{ default:false })
            .with_description("Let this player exceed the budget while the GPU has spare capacity. Return to the configured budget when other players need it."),
    ])
}

#[cfg(windows)]
pub fn limiter(
    reader: vibeshine_sdk::settings::Reader,
) -> vibeshine_sdk::application::windows::JobLimiter {
    // Pin the configured local identity at registration, like the input provider.
    let owner = super::pacing::Owner::configured();
    limiter_for(reader, move || owner)
}

#[cfg(windows)]
pub(crate) fn limiter_for(
    reader: vibeshine_sdk::settings::Reader,
    owner: impl Fn() -> Result<super::pacing::Owner, &'static str> + Send + Sync + 'static,
) -> vibeshine_sdk::application::windows::JobLimiter {
    std::sync::Arc::new(move |context, job, activity, rate| {
        let read = || -> Result<_, vibeshine_sdk::settings::Error> {
            let s = reader.snapshot()?;
            Ok((s.get::<f64>(BUDGET)?.round() as u8, s.get::<bool>(BORROW)?))
        };
        let (budget, borrow) = read().map_err(|e| {
            let _ = context.logger().log_warning(
                "Multiseat GPU settings unavailable",
                &e.to_string(),
                "The game continues without a per-session frame limit",
            );
            std::io::Error::other(e)
        })?;
        super::pacing::start_for(context, job, activity, rate, budget, borrow, owner())
    })
}

#[cfg(windows)]
pub enum Controller {
    Managed,
    Private(super::PrivatePads),
    Driver(super::Multiuser),
}

#[cfg(windows)]
impl Controller {
    pub fn preparation(&self) -> Option<impl vibeshine_sdk::session::StreamHooks> {
        match self {
            Self::Private(pads) => Some(pads.preparation()),
            Self::Managed | Self::Driver(_) => None,
        }
    }

    pub fn game_environment(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Managed | Self::Private(_) => &[],
            Self::Driver(pads) => pads.0.game_environment(),
        }
    }

    pub fn session_audio(&self) -> bool {
        matches!(self, Self::Driver(_))
    }
}

#[cfg(windows)]
impl vibeshine_sdk::session::StreamHooks for Controller {
    fn input(
        &self,
        info: &super::StreamInfo,
        context: &super::ProviderContext,
        input: &mut super::InputHooks,
        feedback: &mut super::FeedbackHooks,
    ) {
        match self {
            Self::Managed => {}
            Self::Private(pads) => pads.input(info, context, input, feedback),
            Self::Driver(pads) => pads.input(info, context, input, feedback),
        }
    }
}

#[cfg(windows)]
pub fn configure<F>(
    value: &std::ffi::OsStr,
    grant: impl FnOnce() -> F,
) -> Result<(Controller, ClientFeature), &'static str>
where
    F: Fn(
            &vibeshine_sdk::network::Purpose,
        )
            -> vibeshine_sdk::network::NetworkResult<Box<dyn vibeshine_sdk::network::TcpServer>>
        + Send
        + Sync
        + 'static,
{
    use super::{Mode, Multiuser, private_pads, profile_capability, seat_capability};
    if value == "xinput" {
        let role = match std::env::var_os("VIBESHINE_MULTIUSER_PROFILE").as_deref() {
            Some(flag) if flag == "1" => profile_capability,
            None => seat_capability,
            _ => {
                return Err(
                    "Use 1 for a secondary profile host or leave VIBESHINE_MULTIUSER_PROFILE unset",
                );
            }
        };
        let controller = match std::env::var("VIBESHINE_MULTIUSER_PLAYER") {
            Ok(name) => Controller::Private(private_pads(&name)?),
            Err(std::env::VarError::NotPresent) => Controller::Managed,
            Err(_) => return Err("Invalid Windows player name"),
        };
        return Ok((controller, suggestion(role)));
    }
    let pads = match value.to_str() {
        Some("1") => Multiuser::new(Mode::Exclusive, grant()),
        Some("sdl") => Multiuser::new(Mode::Sdl, grant()),
        Some("vhf") => Multiuser::vhf(),
        _ => return Err("VIBESHINE_MULTIUSER must be 0, 1, sdl, vhf or xinput"),
    };
    Ok((Controller::Driver(pads), suggestion(seat_capability)))
}

#[cfg(windows)]
pub fn supervised() -> bool {
    std::env::var_os("VIBESHINE_MULTIUSER_SUPERVISED").as_deref() == Some(std::ffi::OsStr::new("1"))
}

#[cfg(windows)]
pub type Diagnostic = (&'static str, fn() -> &'static str, &'static str, bool);

/// One inventory probe and one longer cold counter probe, only on CLI startup.
#[cfg(windows)]
pub fn diagnostics(args: &[String]) -> Option<Result<[Diagnostic; 2], &'static str>> {
    if args.first()?.as_str() != "multiuser-check" {
        return None;
    }
    let controller: fn() -> &'static str = match &args[1..] {
        [] => || {
            if super::controller_inventory_available() {
                "The USB/IP driver answered the inventory query"
            } else {
                "The USB/IP driver is unavailable or incompatible. Controller input needs usbip-win2"
            }
        },
        [mode] if mode == "vhf" => super::vhf_readiness,
        [mode] if mode == "xinput" => super::private_readiness,
        _ => return Some(Err("Use multiuser-check with optional vhf or xinput")),
    };
    Some(Ok([
        (
            "controller",
            controller,
            "Controller verification timed out",
            false,
        ),
        (
            "pacing",
            if args.get(1).is_some_and(|s| s == "xinput") {
                super::pacing::profile_readiness
            } else {
                super::pacing_readiness
            },
            "GPU counter verification timed out",
            true,
        ),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_has_no_isolated_launch_binding() {
        let local = local_status();
        assert_eq!((local.capability)(), Some("console-only"));
        assert!(local.exclusive.is_none());
    }

    #[test]
    fn paired_contract_and_operator_defaults() {
        let f = suggestion(|| Some("isolated"));
        assert_eq!(f.exclusive.unwrap().namespace, "seat-v1");
        assert_eq!(f.client, "core.multiseat");
        let schema = settings().unwrap();
        let values = schema.effective_values(&Default::default()).unwrap();
        assert_eq!(values[BUDGET].as_f64(), Some(60.));
        assert_eq!(values[BORROW].as_bool(), Some(false));
        assert!(!schema.fields[0].kind.accepts_value(&9.into()));
        assert!(schema.fields[0].kind.accepts_value(&45.into()));
    }
}
