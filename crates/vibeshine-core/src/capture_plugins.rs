//! Amaterasu's Virtual Screen adapter for signed SDK observers.
use std::path::Path;
use vibeshine_display_engine::capture::{FrameColor, VirtualFrame, VirtualScreenSource};
use vibeshine_module_state::{
    PluginSettings,
    interfaces::CaptureDiagnostics,
    observers::{CaptureObservers, Color, Frame, Source},
};
use vibeshine_sdk::{logging::Logger, stream::CaptureHooks};

#[cfg(test)]
pub(crate) use vibeshine_module_state::observers::packages;

/// Approved isolated observers, owned by one capture provider instance.
pub struct CapturePlugins(CaptureObservers);

impl CapturePlugins {
    pub fn load(config: &Path, logger: Logger) -> Self {
        Self::load_configured(config, &CaptureDiagnostics::with_sink(logger), None)
    }

    pub fn load_with_settings(config: &Path, logger: Logger, settings: &PluginSettings) -> Self {
        Self::load_configured(
            config,
            &CaptureDiagnostics::with_sink(logger),
            Some(settings),
        )
    }

    pub(crate) fn load_configured(
        config: &Path,
        diagnostics: &CaptureDiagnostics,
        settings: Option<&PluginSettings>,
    ) -> Self {
        Self(CaptureObservers::load_configured(
            config,
            diagnostics,
            settings,
            "vibeshine-core",
        ))
    }

    /// Observe the selected source without passing any frame handles to workers.
    pub fn append(self, hooks: &mut CaptureHooks<VirtualFrame>, source: VirtualScreenSource) {
        self.0.append(
            hooks,
            Source {
                card: source.card,
                connector: source.connector,
            },
            metadata,
        );
    }
}

fn metadata(frame: &VirtualFrame) -> Frame {
    Frame {
        width: frame.width,
        height: frame.height,
        fourcc: frame.fourcc,
        modifier: frame.modifier,
        sequence: frame.sequence,
        timestamp_ns: frame.timestamp_ns,
        color: match frame.color {
            FrameColor::Unknown => Color::Unknown,
            FrameColor::Srgb => Color::Srgb,
            FrameColor::Bt2020Pq(_) => Color::Bt2020Pq,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command, sync::mpsc, thread, time::Duration};
    use vibeshine_module_state::observers::MAX_CONFIG;
    use vibeshine_sdk::logging::Diagnostic;

    #[test]
    fn virtual_frame_projects_only_capture_metadata() {
        for (color, expected) in [
            (FrameColor::Unknown, Color::Unknown),
            (FrameColor::Srgb, Color::Srgb),
            (FrameColor::Bt2020Pq([8; 32]), Color::Bt2020Pq),
        ] {
            let frame = VirtualFrame {
                width: 1920,
                height: 1080,
                fourcc: u32::from_le_bytes(*b"XR24"),
                modifier: 100,
                sequence: 64,
                timestamp_ns: 8000,
                color,
                gamma_lut: None,
                planes: Vec::new(),
            };
            assert_eq!(
                metadata(&frame),
                Frame {
                    width: 1920,
                    height: 1080,
                    fourcc: u32::from_le_bytes(*b"XR24"),
                    modifier: 100,
                    sequence: 64,
                    timestamp_ns: 8000,
                    color: expected,
                }
            );
        }
    }

    #[test]
    fn invalid_observer_configs_fall_back_even_when_the_sink_stalls() {
        let mut nonce = [0; 16];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let config = std::env::temp_dir().join(data_encoding::HEXLOWER.encode(&nonce));
        assert!(
            Command::new("mkfifo")
                .arg(&config)
                .status()
                .unwrap()
                .success()
        );

        let check = |config: &Path| {
            let (send, records) = mpsc::channel();
            let (release, released) = mpsc::channel::<()>();
            let released = std::sync::Mutex::new(released);
            let logger = Logger::with_diagnostics(move |record| {
                send.send(record.clone()).unwrap();
                let _ = released.lock().unwrap().recv();
                Ok(())
            });
            let (finish, finished) = mpsc::channel();
            let config_path = config.to_owned();
            let load = thread::spawn(move || {
                let observers = CapturePlugins::load(&config_path, logger);
                finish.send(observers.0.is_empty()).unwrap();
            });
            let record = records.recv_timeout(Duration::from_secs(1));
            let skipped = finished.recv_timeout(Duration::from_secs(1));
            drop(release);
            fs::remove_file(config).unwrap();
            assert!(skipped.expect("invalid observer configuration stalled startup"));
            load.join().unwrap();
            let Diagnostic::Warning(warning) = record.unwrap() else {
                panic!("expected an observer fallback warning");
            };
            assert!(warning.reason.contains("regular file of at most 256 KiB"));
            assert!(
                warning
                    .outcome
                    .contains("continues with the selected native source")
            );
        };
        check(&config);

        fs::File::create(&config)
            .unwrap()
            .set_len(MAX_CONFIG as u64 + 1)
            .unwrap();
        check(&config);
    }
}
