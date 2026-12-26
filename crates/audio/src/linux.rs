use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::Duration;
use vibeshine_sdk::audio::{AudioPacket, AudioProvider, AudioStream};
use vibeshine_sdk::logging::Logger;
use vibeshine_sdk::logging::{FailureAction, Warning};
use vibeshine_sdk::outcome::Decision;

use super::{AudioProcessing, CHANNELS, opus};

const MAX_SAMPLES: usize = 480;
/// Captures only the current default output monitor and encodes stereo Opus.
pub struct LinuxDesktopAudioProvider {
    pub duration_ms: u32,
    pub sink: Option<String>,
}
impl AudioProvider for LinuxDesktopAudioProvider {
    fn open(&self, decision: &mut Decision) -> io::Result<Box<dyn AudioStream>> {
        self.open_with_processing(decision, None)
    }
}

impl LinuxDesktopAudioProvider {
    pub fn open_with_processing(
        &self,
        decision: &mut Decision,
        processing: Option<AudioProcessing>,
    ) -> io::Result<Box<dyn AudioStream>> {
        match LinuxDesktopAudio::start_processed(self.duration_ms, self.sink.as_deref(), processing)
        {
            Ok(stream) => {
                *decision = Decision::fulfilled();
                Ok(Box::new(stream))
            }
            Err(error) => {
                *decision = failed(
                    "Desktop audio unavailable",
                    "The monitor capture or Opus encoder could not start",
                );
                Err(error)
            }
        }
    }
}

pub struct LinuxDesktopAudio {
    child: Option<Child>,
    packets: Receiver<io::Result<AudioPacket>>,
    cancelled: Arc<AtomicBool>,
}
impl LinuxDesktopAudio {
    pub fn start(duration_ms: u32) -> io::Result<Self> {
        Self::start_with_sink(duration_ms, None)
    }
    /// Capture the monitor of an explicitly named output sink, without changing
    /// server defaults. `None` selects the session's default output monitor.
    pub fn start_with_sink(duration_ms: u32, sink: Option<&str>) -> io::Result<Self> {
        Self::start_processed(duration_ms, sink, None)
    }

    fn start_processed(
        duration_ms: u32,
        sink: Option<&str>,
        processing: Option<AudioProcessing>,
    ) -> io::Result<Self> {
        let logger = Logger::stderr("desktop-audio");
        let result = match sink {
            Some(name)
                if !name.is_empty()
                    && name.len() <= 247
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) =>
            {
                Self::start_source(
                    duration_ms,
                    logger.clone(),
                    &format!("{name}.monitor"),
                    processing,
                )
            }
            Some(_) => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid output sink name",
            )),
            None => {
                let source = std::env::var("VIBESHINE_AUDIO_MONITOR_SOURCE")
                    .unwrap_or_else(|_| "@DEFAULT_MONITOR@".into());
                Self::start_source(duration_ms, logger.clone(), &source, processing)
            }
        };
        if result.is_err() {
            let _ = logger.log_warning(
                "Desktop audio unavailable",
                "The monitor capture or Opus encoder could not start",
                "This audio provider cannot supply the stream",
            );
        }
        result
    }
    fn start_source(
        duration_ms: u32,
        logger: Logger,
        source: &str,
        processing: Option<AudioProcessing>,
    ) -> io::Result<Self> {
        let samples = match duration_ms {
            5 => 240,
            10 => 480,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsupported audio packet duration",
                ));
            }
        };
        let encoder = opus::Encoder::new(processing)?;
        // A session-specific sink can be selected without changing server defaults.
        if source != "@DEFAULT_MONITOR@"
            && !(source.ends_with(".monitor")
                && source.len() <= 255
                && source
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "audio source must be an output monitor",
            ));
        }
        let mut child = Command::new("parec")
            .arg(format!("--device={source}"))
            .args([
                "--format=s16le",
                "--rate=48000",
                "--channels=2",
                "--channel-map=front-left,front-right",
                "--latency-msec=10",
                "--process-time-msec=5",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("monitor output unavailable"))?;
        let (tx, packets) = mpsc::sync_channel(4);
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        if let Err(e) = thread::Builder::new()
            .name("desktop-audio".into())
            .spawn(move || capture(stdout, encoder, tx, logger, samples, worker_cancelled))
        {
            let _ = child.kill();
            thread::spawn(move || {
                let _ = child.wait();
            });
            return Err(e);
        }
        Ok(Self {
            child: Some(child),
            packets,
            cancelled,
        })
    }
    pub fn next_packet(&mut self, timeout: Duration) -> io::Result<Option<AudioPacket>> {
        match self.packets.recv_timeout(timeout) {
            Ok(Ok(packet)) => Ok(Some(packet)),
            Ok(Err(error)) => Err(error),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => {
                Err(io::Error::other("desktop audio capture stopped"))
            }
        }
    }
}
impl AudioStream for LinuxDesktopAudio {
    fn cleanup(&mut self) -> vibeshine_sdk::lifecycle::CleanupResult {
        self.stop();
        Ok(())
    }

    fn next_packet(
        &mut self,
        timeout: Duration,
        decision: &mut Decision,
    ) -> io::Result<Option<AudioPacket>> {
        let result = Self::next_packet(self, timeout);
        *decision = if result.is_ok() {
            Decision::fulfilled()
        } else {
            failed(
                "Desktop audio stopped",
                "The monitor capture or Opus encoder failed",
            )
        };
        result
    }
}
impl LinuxDesktopAudio {
    fn stop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(mut child) = self.child.take() {
            if child.kill().is_err() && child.try_wait().ok().flatten().is_none() {
                let _ = Logger::stderr("desktop-audio").log_warning(
                    "Desktop audio cleanup failed",
                    "The capture process could not be stopped",
                    "Stream cleanup continues",
                );
            }
            // Reaping cannot hold up stream teardown.
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}
impl Drop for LinuxDesktopAudio {
    fn drop(&mut self) {
        self.stop();
    }
}
fn capture(
    mut input: impl Read,
    mut encoder: opus::Encoder,
    tx: SyncSender<io::Result<AudioPacket>>,
    logger: Logger,
    samples: usize,
    cancelled: Arc<AtomicBool>,
) {
    let mut raw = [0_u8; MAX_SAMPLES * CHANNELS * 2];
    let mut congested = false;
    let mut sequence = 0_u64;
    loop {
        let result = input
            .read_exact(&mut raw[..samples * CHANNELS * 2])
            .and_then(|()| {
                let mut pcm = [0_i16; MAX_SAMPLES * CHANNELS];
                for (sample, bytes) in pcm
                    .iter_mut()
                    .zip(raw[..samples * CHANNELS * 2].as_chunks::<2>().0.iter())
                {
                    *sample = i16::from_le_bytes([bytes[0], bytes[1]]);
                }
                encoder
                    .encode(&mut pcm[..samples * CHANNELS])
                    .map(|data| AudioPacket { sequence, data })
            });
        if result.is_err() {
            if cancelled.load(Ordering::Acquire) {
                break;
            }
            let _ = logger.log_warning(
                "Desktop audio stopped",
                "The monitor source or Opus encoder failed",
                "This audio provider cannot supply further packets",
            );
            let _ = tx.try_send(result);
            break;
        }
        sequence = sequence.wrapping_add(1);
        match tx.try_send(result) {
            Ok(()) => congested = false,
            Err(TrySendError::Full(_)) => {
                if !congested {
                    let _ = logger.log_warning(
                        "Desktop audio packets dropped",
                        "The audio consumer could not keep up",
                        "Some desktop audio will be skipped",
                    );
                    congested = true;
                }
            }
            Err(TrySendError::Disconnected(_)) => break,
        }
    }
}

fn failed(warning: &str, reason: &str) -> Decision {
    Decision::with_explanation(
        Warning::new(
            warning,
            reason,
            "This audio operation cannot supply a packet",
        )
        .for_operation("audio.capture", FailureAction::FailOperation),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn source_failure_is_reported_after_queued_packet_and_next_capture_works() {
        let mut pcm = [0_i16; 240 * CHANNELS];
        for (i, [left, right]) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            *left = if i % 48 < 24 { 12000 } else { -12000 };
            *right = -*left;
        }
        let data: Vec<_> = pcm.iter().flat_map(|x| x.to_le_bytes()).collect();
        let one_capture = |processing| {
            let (tx, rx) = mpsc::sync_channel(4);
            capture(
                &data[..],
                opus::Encoder::new(processing).unwrap(),
                tx,
                Logger::stderr("audio-test"),
                240,
                Arc::new(AtomicBool::new(false)),
            );
            let packet = rx.recv().unwrap().unwrap();
            assert_eq!(packet.sequence, 0);
            assert_eq!(packet.data.len(), 60);
            assert!(rx.recv().unwrap().is_err());
            packet.data
        };
        let processed = one_capture(Some(AudioProcessing::new(
            vibeshine_sdk::session::processing::AudioPlan::new(0, 100).unwrap(),
            || true,
            Logger::stderr("audio-test"),
        )));
        // Losing the source retires the plan along with its encoder. A new
        // capture starts clean even if the previous lease was still active.
        let original = one_capture(None);
        assert_eq!(
            original,
            opus::Encoder::new(None).unwrap().encode(&mut pcm).unwrap()
        );
        assert_ne!(processed, original);
    }
    #[test]
    fn retiring_capture_does_not_wait_for_a_stalled_reader() {
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        let (_tx, packets) = mpsc::sync_channel(1);
        let capture = LinuxDesktopAudio {
            child: Some(child),
            packets,
            cancelled: Arc::new(AtomicBool::new(false)),
        };
        let started = std::time::Instant::now();
        drop(capture);
        assert!(started.elapsed() < Duration::from_millis(250));
    }
    /// Requires a running PulseAudio-compatible server and its command-line tools.
    /// The sink is private to this test and never becomes a server default.
    #[test]
    #[ignore = "requires a running PulseAudio-compatible server"]
    fn isolated_monitor_stereo_and_latency() {
        check_monitor(false)
    }

    #[test]
    #[ignore = "requires a running PulseAudio-compatible server"]
    fn isolated_monitor_restores_levels_during_capture() {
        check_monitor(true)
    }

    fn check_monitor(withdraw: bool) {
        use std::ffi::{c_int, c_void};
        use std::io::Write;
        use std::time::Instant;
        struct Module(String);
        impl Drop for Module {
            fn drop(&mut self) {
                let _ = Command::new("pactl")
                    .args(["unload-module", &self.0])
                    .status();
            }
        }
        let sink = format!("vibeshine_audio_test_{}_{withdraw}", std::process::id());
        let module = Command::new("pactl")
            .args([
                "load-module",
                "module-null-sink",
                &format!("sink_name={sink}"),
                "rate=48000",
                "channels=2",
            ])
            .output()
            .unwrap();
        assert!(
            module.status.success(),
            "{}",
            String::from_utf8_lossy(&module.stderr)
        );
        let _module = Module(String::from_utf8(module.stdout).unwrap().trim().into());
        let provider = LinuxDesktopAudioProvider {
            duration_ms: 5,
            sink: Some(sink.clone()),
        };
        let active = Arc::new(AtomicBool::new(true));
        let lease = active.clone();
        let source = vibeshine::stream_layers::AudioLayer::start_with_context(
            Logger::stderr("private-audio-test"),
            move |context| {
                let plan = withdraw.then(|| {
                    AudioProcessing::new(
                        vibeshine_sdk::session::processing::AudioPlan::new(25, 100).unwrap(),
                        move || lease.load(Ordering::Acquire),
                        context.logger().clone(),
                    )
                });
                let mut decision = Decision::default();
                let stream = provider.open_with_processing(&mut decision, plan)?;
                decision.check_result(true).unwrap();
                Ok(stream)
            },
        )
        .unwrap();
        let ready_by = Instant::now() + Duration::from_secs(2);
        while source
            .request_packet(Duration::from_millis(50))
            .unwrap()
            .wait()
            .unwrap()
            .is_none()
        {
            assert!(Instant::now() < ready_by);
        }
        let mut player = Command::new("pacat")
            .args([
                "--playback",
                "--raw",
                "--format=s16le",
                "--rate=48000",
                "--channels=2",
                "--latency-msec=10",
                &format!("--device={sink}"),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut input = player.stdin.take().unwrap();
        let started = Instant::now();
        let writer = thread::spawn(move || {
            let mut bytes = Vec::with_capacity(48000 * 4);
            for i in 0..48000 {
                for frequency in [440.0_f64, 880.0] {
                    let sample = ((std::f64::consts::TAU * frequency * i as f64 / 48000.0).sin()
                        * 16000.0) as i16;
                    bytes.extend_from_slice(&sample.to_le_bytes());
                }
            }
            let _ = input.write_all(&bytes);
            drop(input);
            let _ = player.wait();
        });
        #[allow(unsafe_code)]
        unsafe {
            let library = libloading::Library::new("libopus.so.0").unwrap();
            let create: libloading::Symbol<
                unsafe extern "C" fn(c_int, c_int, *mut c_int) -> *mut c_void,
            > = library.get(b"opus_decoder_create\0").unwrap();
            let decode: libloading::Symbol<
                unsafe extern "C" fn(
                    *mut c_void,
                    *const u8,
                    c_int,
                    *mut i16,
                    c_int,
                    c_int,
                ) -> c_int,
            > = library.get(b"opus_decode\0").unwrap();
            let destroy: libloading::Symbol<unsafe extern "C" fn(*mut c_void)> =
                library.get(b"opus_decoder_destroy\0").unwrap();
            let mut error = 0;
            let decoder = create(48000, 2, &mut error);
            assert_eq!(error, 0);
            let mut decoded = Vec::<i16>::new();
            let mut onset = None;
            let mut previous = None;
            let deadline = Instant::now() + Duration::from_secs(3);
            while decoded.len() < 48000 && Instant::now() < deadline {
                if let Some(packet) = source
                    .request_packet(Duration::from_millis(100))
                    .unwrap()
                    .wait()
                    .unwrap()
                {
                    let mut samples = [0_i16; 480];
                    assert_eq!(
                        decode(
                            decoder,
                            packet.data.as_ptr(),
                            packet.data.len() as c_int,
                            samples.as_mut_ptr(),
                            240,
                            0
                        ),
                        240
                    );
                    if onset.is_none() && samples.iter().any(|v| v.unsigned_abs() > 3000) {
                        onset = Some(started.elapsed());
                    }
                    if onset.is_some() {
                        if let Some(last) = previous.replace(packet.sequence) {
                            assert_eq!(packet.sequence, last + 1, "a captured packet was lost");
                        }
                        decoded.extend_from_slice(&samples);
                        if withdraw && decoded.len() == 19_200 {
                            active.store(false, Ordering::Release);
                        }
                    }
                }
            }
            destroy(decoder);
            drop(source);
            let latency = onset.expect("no decoded test tone");
            assert!(latency < Duration::from_millis(500), "onset {latency:?}");
            assert!(decoded.len() >= 24000);
            let energy = |pcm: &[i16], channel: usize, hz: f64| {
                let (mut re, mut im) = (0.0, 0.0);
                for (i, frame) in pcm.as_chunks::<2>().0.iter().enumerate() {
                    let phase = std::f64::consts::TAU * hz * i as f64 / 48000.0;
                    re += frame[channel] as f64 * phase.cos();
                    im += frame[channel] as f64 * phase.sin();
                }
                re.hypot(im)
            };
            if withdraw {
                // Compare settled 100 ms windows, outside Opus lookahead
                // and any packets queued when the approval was withdrawn.
                let stereo_ratio = |pcm: &[i16]| energy(pcm, 0, 440.) / energy(pcm, 1, 880.);
                assert_eq!(decoded.len(), 48_000);
                let before = stereo_ratio(&decoded[4800..14400]);
                let after = stereo_ratio(&decoded[33600..43200]);
                eprintln!("L/R ratio before={before:.3} after={after:.3}");
                assert!((0.19..0.31).contains(&before));
                assert!((0.9..1.1).contains(&after));
            }
            let (ll, lr, rl, rr) = (
                energy(&decoded, 0, 440.0),
                energy(&decoded, 0, 880.0),
                energy(&decoded, 1, 440.0),
                energy(&decoded, 1, 880.0),
            );
            eprintln!(
                "private monitor onset={latency:?}, channel energies L440={ll:.0} L880={lr:.0} R440={rl:.0} R880={rr:.0}"
            );
            assert!(
                ll > lr * 3.0 && rr > rl * 3.0,
                "stereo channels do not match their test tones"
            );
        }
        writer.join().unwrap();
    }
    #[test]
    fn rejects_unsupported_packet_duration() {
        assert!(LinuxDesktopAudio::start(20).is_err());
    }
}
