//! Optional timing-only trace. Keep serialization and disk I/O off the SDK
//! event collector and never make a provider wait for a diagnostic sample.
use super::{Action, State, micros};
use serde::Serialize;
use std::{
    fs::OpenOptions,
    io::{self, BufWriter, Write},
    path::Path,
    sync::mpsc::{self, Receiver, SyncSender, TrySendError},
    time::{Duration, Instant},
};

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Record {
    Frame {
        id: u64,
        instance: u64,
        origin: &'static str,
        budget_us: u64,
        at_us: u64,
        elapsed_us: u64,
        overdue: bool,
        outcome: State,
        capture_us: Option<u64>,
        submit_us: Option<u64>,
        output_us: Option<u64>,
        ready_us: Option<u64>,
        socket_us: Option<u64>,
    },
    Checkpoint {
        observed: u64,
        export_dropped: u64,
        diagnostics_dropped: u64,
        finished: bool,
    },
}

pub(super) struct VideoTrace {
    sender: SyncSender<Record>,
    duration: Duration,
    first: Option<Instant>,
    observed: u64,
    lost: u64,
}

fn warn(cause: &str) {
    let _ = crate::diagnostic_logger("vibeshine-core").log_warning(
        "Video timing trace unavailable",
        cause,
        "The recording is missing or incomplete. Streaming and ordinary diagnostics continue.",
    );
}

impl VideoTrace {
    pub(super) fn configured(dir: &Path, run: &str) -> Option<Self> {
        let setting = std::env::var_os("VIBESHINE_VIDEO_TRACE_SECONDS")?;
        let Some(seconds @ 1..=3600) = setting.to_str().and_then(|s| s.parse::<u64>().ok()) else {
            warn("VIBESHINE_VIDEO_TRACE_SECONDS must be an integer from 1 to 3600");
            return None;
        };
        let path = dir.join(format!("video-{run}.jsonl"));
        let (sender, receiver) = mpsc::sync_channel(512);
        if std::thread::Builder::new()
            .name("video-trace".into())
            .spawn(move || {
                if let Err(error) = write(&path, seconds, receiver) {
                    warn(&format!("Could not write video timings ({})", error.kind()));
                }
            })
            .is_err()
        {
            warn("Could not start the video timing writer");
            return None;
        }
        Some(Self {
            sender,
            duration: Duration::from_secs(seconds),
            first: None,
            observed: 0,
            lost: 0,
        })
    }

    pub(super) fn record(&mut self, action: &Action, outcome: State, now: Instant) {
        let origin = match action.operation.as_str() {
            "video.presentation" => "presentation",
            "video.capture_observed" => "capture_observed",
            "video.output_observed" => "output_observed",
            _ => return,
        };
        let elapsed = now.saturating_duration_since(*self.first.get_or_insert(now));
        if elapsed >= self.duration {
            return;
        }
        let stage = |name| {
            action
                .stages
                .iter()
                .find(|s| s.name == name)
                .map(|s| s.elapsed_us)
        };
        self.observed += 1;
        // Bound disk use even if the host has many simultaneous streams.
        if self.observed > 1_000_000 {
            self.lost += 1;
            return;
        }
        if self
            .sender
            .try_send(Record::Frame {
                id: action.id,
                instance: action.instance,
                origin,
                budget_us: action.budget_us,
                at_us: micros(elapsed),
                elapsed_us: action.elapsed_us,
                overdue: action.overdue,
                outcome,
                capture_us: stage("capture.observed"),
                submit_us: stage("encoder.submitted"),
                output_us: stage("encoder.output_observed"),
                ready_us: stage("admission.transport_ready"),
                socket_us: stage("video.socket_accepted"),
            })
            .is_err()
        {
            self.lost += 1;
        }
    }

    // Retry the final marker if a full queue prevents publication this tick.
    pub(super) fn checkpoint(&self, now: Instant, diagnostics_dropped: u64) -> bool {
        let Some(first) = self.first else {
            return false;
        };
        let finished = now.saturating_duration_since(first) >= self.duration;
        match self.sender.try_send(Record::Checkpoint {
            observed: self.observed,
            export_dropped: self.lost,
            diagnostics_dropped,
            finished,
        }) {
            Ok(()) => finished,
            Err(TrySendError::Full(_)) => false,
            Err(TrySendError::Disconnected(_)) => true,
        }
    }
}

fn write(path: &Path, seconds: u64, receiver: Receiver<Record>) -> io::Result<()> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = BufWriter::new(options.write(true).create_new(true).open(path)?);
    writeln!(file, r#"{{"video_trace":1,"seconds":{seconds}}}"#)?;
    file.flush()?;
    for record in receiver {
        serde_json::to_writer(&mut file, &record)?;
        file.write_all(b"\n")?;
        if matches!(record, Record::Checkpoint { .. }) {
            file.flush()?;
        }
    }
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logging::diagnostics::{Collector, Event, Outcome, Track};
    use std::sync::Arc;

    #[test]
    fn creates_private_trace_once_and_flushes_valid_json() {
        let path =
            std::env::temp_dir().join(format!("video-trace-{}.jsonl", getrandom::u64().unwrap()));
        let (sender, receiver) = mpsc::sync_channel(1);
        sender
            .try_send(Record::Checkpoint {
                observed: 0,
                export_dropped: 0,
                diagnostics_dropped: 0,
                finished: true,
            })
            .unwrap();
        drop(sender);
        write(&path, 3, receiver).unwrap();
        let error = write(&path, 5, mpsc::sync_channel(1).1).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o077, 0);
        }
        let data = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        let lines: Vec<serde_json::Value> = data
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines[0], serde_json::json!({"video_trace":1,"seconds":3}));
        assert_eq!(lines[1]["finished"], true);
    }

    #[test]
    fn records_fast_frames_before_incident_filtering_and_accounts_for_loss() {
        let now = Instant::now();
        let mut collector = Collector::new(now, 0, "test".into());
        let (sender, receiver) = mpsc::sync_channel(1);
        collector.video_trace = Some(VideoTrace {
            sender,
            duration: Duration::from_secs(1),
            first: None,
            observed: 0,
            lost: 0,
        });
        for id in 1..=2 {
            collector.record(Event::Queued {
                id,
                parent: None,
                flow: Some(id),
                instance: 77,
                plugin: Arc::from("moonlight-session"),
                operation: Arc::from("video.presentation"),
                track: Track::Video,
                budget: Duration::from_millis(8),
                at: now,
                terminal_lost: Arc::default(),
            });
            collector.record(Event::Stage {
                id,
                name: "encoder.output_observed",
                at: now + Duration::from_micros(2050),
            });
            collector.record(Event::Finished {
                id,
                outcome: Outcome::Completed,
                at: now + Duration::from_millis(3),
            });
        }
        assert!(collector.incidents.is_empty());
        let trace = collector.video_trace.unwrap();
        let end = now + Duration::from_secs(2);
        assert!(!trace.checkpoint(end, 5));
        let sample = serde_json::to_value(receiver.try_recv().unwrap()).unwrap();
        assert_eq!(sample["origin"], "presentation");
        assert_eq!(sample["output_us"], 2050);
        assert_eq!(sample["outcome"], "completed");
        assert!(sample["ready_us"].is_null());
        assert!(trace.checkpoint(end, 5));
        assert!(matches!(
            receiver.try_recv().unwrap(),
            Record::Checkpoint {
                observed: 2,
                export_dropped: 1,
                diagnostics_dropped: 5,
                finished: true
            }
        ));
    }
}
