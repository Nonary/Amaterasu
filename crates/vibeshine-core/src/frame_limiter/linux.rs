//! Built-in Linux frame limiter. All effects belong to the child process tree.
use crate::config::Settings;
use std::{
    ffi::OsString,
    os::unix::fs::PermissionsExt,
    panic::{AssertUnwindSafe, catch_unwind},
    process::Command,
};
use vibeshine_sdk::{
    frame_limiter::{AutomaticPolicy, FrameLimiter, FrameRate, LaunchPlan},
    logging::{FailureAction, Logger, Warning},
    outcome::{Completion, Decision, report_violation},
    stream::ProviderResult,
};

#[path = "proton.rs"]
pub(crate) mod proton;

const SHIM: &str = "/usr/$LIB/mangohud/libMangoHud_shim.so";
const OPERATION: &str = "frame_limiter.prepare";

#[derive(Clone)]
pub(crate) struct Policy {
    enabled: bool,
    automatic: bool,
    provider: String,
    fps: f64,
    preset: String,
    method: String,
    graph: bool,
    disable_vsync: bool,
}

impl Policy {
    pub(crate) fn read(
        settings: &Settings,
        overrides: Option<&serde_json::Map<String, serde_json::Value>>,
    ) -> Option<Self> {
        let value = |key: &str| {
            is_application_option(key)
                .then(|| overrides.and_then(|values| values.get(key)))
                .flatten()
                .filter(|value| !value.is_null())
                .or_else(|| settings.option(key))
        };
        let text = |key| value(key).and_then(|value| value.as_str());
        let enabled = |key| value(key).and_then(|value| value.as_bool()) == Some(true);
        let provider = text("frame_limiter_provider").unwrap_or_default();
        (provider != "none").then(|| Self {
            enabled: enabled("frame_limiter_enable"),
            automatic: matches!(
                text("frame_limiter_auto_virtual_framegen"),
                Some("enabled" | "vrr" | "legacy")
            ),
            provider: provider.into(),
            fps: value("frame_limiter_fps_limit")
                .and_then(|value| value.as_f64())
                .unwrap_or(f64::NAN),
            preset: text("mangohud_preset").unwrap_or_default().into(),
            method: text("mangohud_limiter_method").unwrap_or_default().into(),
            graph: enabled("mangohud_always_show_graph"),
            disable_vsync: enabled("frame_limiter_disable_vsync"),
        })
    }

    pub(crate) fn requested(&self, context: AutomaticPolicy) -> bool {
        AutomaticPolicy {
            auto_virtual_frame_generation: self.automatic,
            ..context
        }
        .requested(self.enabled)
    }

    fn resolve(&self, context: AutomaticPolicy, logger: &Logger) -> Option<(FrameRate, Backend)> {
        let rate = if self.fps == 0.0 {
            context.resolve_rate(None)
        } else {
            rate(self.fps)
        };
        let Some(rate) = rate else {
            warn(
                logger,
                "The configured or negotiated frame rate is out of range",
            );
            return None;
        };
        self.select_backend(mangohud_available(), logger)
            .map(|backend| (rate, backend))
    }

    fn select_backend(&self, available: bool, logger: &Logger) -> Option<Backend> {
        let backend = match (self.provider.as_str(), available) {
            ("mangohud-proton", true) => Backend::ProtonWithMangoHud,
            ("auto" | "mangohud-proton", false) | ("proton", _) => Backend::Proton,
            ("auto" | "mangohud", true) => Backend::MangoHud,
            ("mangohud", false) => {
                warn(
                    logger,
                    "MangoHUD was not found on the host executable search path",
                );
                return None;
            }
            _ => {
                warn(
                    logger,
                    "The configured frame limiter provider is unavailable on Linux",
                );
                return None;
            }
        };
        if matches!(self.provider.as_str(), "auto" | "mangohud-proton") && !available {
            let _ = logger.log_warning(
                "MangoHUD unavailable",
                "MangoHUD was not found on the host executable search path",
                "Amaterasu tries the Proton limit without the overlay",
            );
        }
        Some(backend)
    }

    fn overlay_config_is_valid(&self) -> bool {
        matches!(self.preset.as_str(), "custom" | "1" | "2" | "3" | "4")
            && matches!(self.method.as_str(), "early" | "late")
    }

    pub(crate) fn apply(
        &self,
        command: &mut Command,
        context: AutomaticPolicy,
        logger: &Logger,
    ) -> Option<Backend> {
        let (rate, backend) = self.resolve(context, logger)?;
        let provider = Provider {
            policy: self,
            backend,
            logger,
        };
        apply_plan(&provider, rate, command, logger).then_some(backend)
    }
}

pub(crate) fn is_application_option(key: &str) -> bool {
    matches!(
        key,
        "frame_limiter_enable"
            | "frame_limiter_provider"
            | "frame_limiter_fps_limit"
            | "frame_limiter_disable_vsync"
            | "frame_limiter_auto_virtual_framegen"
    )
}

pub(crate) fn rate(fps: f64) -> Option<FrameRate> {
    if !(0.0..=1000.0).contains(&fps) {
        return None;
    }
    FrameRate::from_millihertz((fps * 1000.0).round() as u32)
}

fn apply_plan(
    provider: &impl FrameLimiter,
    rate: FrameRate,
    command: &mut Command,
    logger: &Logger,
) -> bool {
    let completion = catch_unwind(AssertUnwindSafe(|| {
        Completion::run(|decision| provider.prepare(rate, decision))
    }));
    let Ok(completion) = completion else {
        warn(
            logger,
            "The frame limiter provider panicked during launch preparation",
        );
        return false;
    };
    if let Err(cause) = completion.decision.check_result(completion.result.is_ok()) {
        report_violation(
            logger,
            OPERATION,
            cause,
            "The application launches without an Amaterasu frame limit",
        );
        return false;
    }
    let Ok(plan) = completion.result else {
        return false;
    };
    for (key, value) in plan.environment {
        if let Some(value) = value {
            command.env(key, value);
        } else {
            command.env_remove(key);
        }
    }
    true
}

pub(crate) fn warn(logger: &Logger, reason: &str) {
    let _ = logger.log_warning(
        "Frame limiter unavailable",
        reason,
        "The application or desktop stream continues without an Amaterasu frame limit",
    );
}

pub(crate) fn mangohud_available() -> bool {
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path)
            .filter(|dir| dir.is_absolute())
            .take(128)
            .any(|dir| {
                dir.join("mangohud")
                    .metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
            })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Backend {
    MangoHud,
    Proton,
    ProtonWithMangoHud,
}

impl Backend {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::MangoHud => "mangohud",
            Self::Proton => "proton",
            Self::ProtonWithMangoHud => "mangohud-proton",
        }
    }
}

struct Provider<'a> {
    policy: &'a Policy,
    backend: Backend,
    logger: &'a Logger,
}

impl FrameLimiter for Provider<'_> {
    fn prepare(&self, rate: FrameRate, decision: &mut Decision) -> ProviderResult<LaunchPlan> {
        let policy = self.policy;
        let overlay = self.backend != Backend::Proton;
        let proton = self.backend != Backend::MangoHud;
        let millihertz = rate.millihertz();
        let fps = format!("{}.{:03}", millihertz / 1000, millihertz % 1000);
        let fps = fps.trim_end_matches('0').trim_end_matches('.');
        let mut plan = LaunchPlan::default();
        let env = &mut plan.environment;

        if overlay && !policy.overlay_config_is_valid() {
            *decision = Decision::explained(
                self.logger,
                Warning::new(
                    "Frame limiter unavailable",
                    "MangoHUD preset or limiter method is invalid",
                    "The application launches without an Amaterasu frame limit",
                )
                .for_operation(OPERATION, FailureAction::FailOperation),
            );
            return Err(std::io::Error::other("invalid MangoHUD settings").into());
        }

        if proton {
            // DXVK uses whole FPS. Keep a sub-1 FPS request from becoming 0 (off).
            let whole = (millihertz + 500) / 1000;
            let whole = whole.max(1);
            let caps = format!(
                "dxvk.maxFrameRate = {whole};dxgi.maxFrameRate = {whole};d3d9.maxFrameRate = {whole}"
            );
            env.insert("DXVK_FRAME_RATE", Some(whole.to_string().into()));
            env.insert("VKD3D_FRAME_RATE", Some(fps.into()));
            env.insert(
                "DXVK_CONFIG",
                Some(extend(std::env::var_os("DXVK_CONFIG"), ";", &caps)),
            );
        }

        if overlay {
            let inherited = std::env::var_os("MANGOHUD_CONFIG");
            let mut conf = OsString::from("read_cfg,");
            conf.push(extend(
                inherited,
                ",",
                &format!("fps_limit_method={}", policy.method),
            ));
            if policy.preset != "custom" {
                conf.push(format!(",preset={}", policy.preset));
            }
            if policy.provider == "auto"
                || self.backend == Backend::ProtonWithMangoHud
                || policy.preset != "custom"
                || policy.graph
            {
                conf.push(",no_display=0");
            }
            if policy.graph {
                conf.push(",frame_timing=1");
            }
            conf.push(format!(",fps_limit={}", if proton { "0" } else { fps }));
            env.insert("MANGOHUD", Some("1".into()));
            env.insert("MANGOHUD_CONFIG", Some(conf));
        } else {
            env.insert("MANGOHUD", None);
            env.insert("MANGOHUD_CONFIG", None);
        }

        env.insert(
            "MANGOHUD_FPS_LIMIT",
            (!proton && millihertz.is_multiple_of(1000)).then(|| fps.into()),
        );
        // The dynamic loader accepts both spaces and colons as separators.
        let preload = std::env::var_os("LD_PRELOAD").unwrap_or_default();
        let mut libraries: Vec<_> = preload
            .as_encoded_bytes()
            .split(|b| *b == b':' || *b == b' ')
            .filter(|entry| !entry.is_empty() && *entry != SHIM.as_bytes())
            .collect();
        if overlay {
            libraries.push(SHIM.as_bytes());
        }
        use std::os::unix::ffi::OsStringExt;
        env.insert(
            "LD_PRELOAD",
            (!libraries.is_empty()).then(|| OsString::from_vec(libraries.join(&b':'))),
        );

        *decision =
            if policy.disable_vsync {
                Decision::explained(self.logger, Warning::new(
                "Frame limiter VSync control unavailable",
                "The Linux launch provider cannot override the game's VSync setting",
                "The frame limit is supplied and the game's VSync setting remains in effect",
            ).for_operation(OPERATION, FailureAction::Degrade))
            } else {
                Decision::fulfilled()
            };
        Ok(plan)
    }
}

fn extend(base: Option<OsString>, separator: &str, suffix: &str) -> OsString {
    let mut value = base.unwrap_or_default();
    if !value.is_empty() {
        value.push(separator);
    }
    value.push(suffix);
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_prefers_mangohud_and_manual_providers_keep_their_roles() {
        use Backend::{MangoHud, Proton, ProtonWithMangoHud};
        let logger = Logger::with_diagnostics(|_| Ok(()));
        let mut policy = Policy::read(&Settings::default(), None).unwrap();
        for (selection, installed, absent) in [
            ("auto", Some(MangoHud), Some(Proton)),
            ("proton", Some(Proton), Some(Proton)),
            ("mangohud", Some(MangoHud), None),
            ("mangohud-proton", Some(ProtonWithMangoHud), Some(Proton)),
            ("unknown", None, None),
        ] {
            policy.provider = selection.into();
            assert_eq!(policy.select_backend(true, &logger), installed);
            assert_eq!(policy.select_backend(false, &logger), absent);
        }
    }

    #[test]
    fn failed_provider_cannot_apply_edits_and_next_call_can_succeed() {
        struct BrokenProvider {
            panics: bool,
        }
        impl FrameLimiter for BrokenProvider {
            fn prepare(&self, _: FrameRate, _: &mut Decision) -> ProviderResult<LaunchPlan> {
                assert!(!self.panics, "injected provider panic");
                Ok(LaunchPlan {
                    environment: [("MANGOHUD_CONFIG", Some("fps_limit=999".into()))].into(),
                })
            }
        }

        let logger = Logger::with_diagnostics(|_| Err(std::io::Error::other("sink unavailable")));
        let rate = FrameRate::from_millihertz(59_940).unwrap();
        let mut command = Command::new("game");
        for panics in [false, true] {
            assert!(!apply_plan(
                &BrokenProvider { panics },
                rate,
                &mut command,
                &logger,
            ));
            assert_eq!(command.get_envs().count(), 0);
        }

        let policy = Policy {
            enabled: true,
            automatic: false,
            provider: "mangohud".into(),
            fps: 59.94,
            preset: "custom".into(),
            method: "late".into(),
            graph: false,
            disable_vsync: true,
        };
        let provider = Provider {
            policy: &policy,
            backend: Backend::MangoHud,
            logger: &logger,
        };
        assert!(apply_plan(&provider, rate, &mut command, &logger));
        let env: std::collections::BTreeMap<_, _> = command.get_envs().collect();
        assert!(
            env[std::ffi::OsStr::new("MANGOHUD_CONFIG")]
                .unwrap()
                .as_encoded_bytes()
                .ends_with(b",fps_limit_method=late,fps_limit=59.94")
        );
        assert_eq!(env[std::ffi::OsStr::new("MANGOHUD_FPS_LIMIT")], None);
    }
}
