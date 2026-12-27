#![cfg(target_os = "linux")]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::num::NonZeroUsize;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use vibeshine::{
    Decision, MemoryAuditRecorder, NetworkHost, StderrEmergencyLog,
    encoder::{EncoderRegistry, EncoderSelection},
    stream_layers::LayerError,
};
use vibeshine_core::{
    PluginSettings,
    capture::VirtualScreenModule,
    encoder::{EncoderModule, register_builtin},
};
use vibeshine_display_engine::capture::{FrameColor, settings::MODULE_ID};
use vibeshine_module_state::Database;
use vibeshine_sdk::encoder::{
    AccessUnit, BitDepth, Codec, ColorInfo, ColorRange, ColorSpace, DrainResult, EncoderConfig,
    FrameKind, FrameRate,
};

const SAMPLE: Duration = Duration::from_secs(5);
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(3);

#[test]
#[ignore = "requires a dedicated Linux Virtual Screen lease, a presenting fixture and FFmpeg"]
fn virtual_screen_feeds_the_selected_encoder_and_decodes_sustained_output() {
    let connector: u32 = setting("VIBESHINE_TEST_CONNECTOR").parse().unwrap();
    let size = setting("VIBESHINE_TEST_SIZE");
    let (width, height) = size.split_once('x').expect("size in WIDTHxHEIGHT form");
    let (width, height): (u32, u32) = (width.parse().unwrap(), height.parse().unwrap());
    let formats: Vec<_> = setting("VIBESHINE_TEST_FOURCC")
        .split(',')
        .map(|fourcc| u32::from_le_bytes(fourcc.as_bytes().try_into().expect("four-byte FourCC")))
        .collect();
    let hdr = match setting("VIBESHINE_TEST_COLOR").as_str() {
        "srgb" => false,
        "bt2020-pq" => true,
        _ => panic!("VIBESHINE_TEST_COLOR must be srgb or bt2020-pq"),
    };
    let minimum_fps: u64 = setting("VIBESHINE_TEST_MIN_FPS").parse().unwrap();
    assert!(minimum_fps >= 2);
    let backend = setting("VIBESHINE_TEST_ENCODER_BACKEND");
    let check_snapshot = std::env::var_os("VIBESHINE_TEST_NVIDIA_SNAPSHOT").is_some();
    let fixed_cadence = std::env::var_os("VIBESHINE_TEST_FIXED_CADENCE").is_some();
    let extension = setting("VIBESHINE_TEST_ENCODER_CODEC");
    let codec = match extension.as_str() {
        "h264" if !hdr => Codec::H264,
        "hevc" => Codec::Hevc,
        "av1" => Codec::Av1,
        _ => panic!("choose h264 for SDR, or hevc or av1 for SDR or HDR"),
    };
    let work = Scratch::new();
    let database = Database::open(&work.0.join("core.sqlite")).unwrap();
    let settings = PluginSettings::new(database.clone());
    let screen = VirtualScreenModule::register(&settings).unwrap();
    let catalog = serde_json::to_value(settings.catalog().unwrap()).unwrap();
    let entry = catalog
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == MODULE_ID)
        .unwrap();
    settings
        .save(
            MODULE_ID,
            entry["revision"].as_u64().unwrap(),
            [("connector".into(), json!(connector))].into(),
        )
        .unwrap();

    let mut config = EncoderConfig::new(
        codec,
        width,
        height,
        FrameRate {
            numerator: 60,
            denominator: 1,
        },
        6_000_000,
        FrameKind::DmaBuf,
    );
    config.adapter = std::env::var("VIBESHINE_TEST_ENCODER_ADAPTER").ok();
    config.bit_depth = if hdr { BitDepth::Ten } else { BitDepth::Eight };
    config.color = ColorInfo {
        space: if hdr {
            ColorSpace::Bt2020Pq
        } else {
            ColorSpace::Bt709
        },
        range: ColorRange::Limited,
        hdr: None,
    };
    let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(128).unwrap()));
    let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
    let mut registry = EncoderRegistry::default();
    register_builtin(&mut registry);
    let mut request = host.manage_request(|_| {});
    let encoder = if std::env::var_os("VIBESHINE_TEST_REQUIRE_ENCODER").is_some() {
        registry
            .start_with_selection(config, request, EncoderSelection::Require(backend.clone()))
            .expect("open the explicitly requested encoder")
    } else {
        EncoderModule::open(&database)
            .unwrap()
            .start(&registry, config, &mut request)
            .expect("open the negotiated encoder")
    };
    let active = host.manage_session(|_| {});
    let active_id = active.id();
    encoder.activate(active).unwrap();
    assert_eq!(encoder.selected().unwrap(), backend);

    let acquired = Arc::new(Mutex::new(BTreeMap::new()));
    let capture_trace = acquired.clone();
    let first_snapshot = Arc::new(Mutex::new(None::<File>));
    let capture = screen
        .start_encoder(&encoder, None, move |_, source, hooks| {
            assert_eq!(source.connector, connector);
            let first_snapshot = first_snapshot.clone();
            let formats = formats.clone();
            hooks.push(move |(), next, _decision| {
                let frame = next.call(())?;
                if let Some(frame) = &frame {
                    assert_eq!((frame.width, frame.height), (width, height));
                    assert!(
                        formats.contains(&frame.fourcc),
                        "unexpected FourCC {}",
                        String::from_utf8_lossy(&frame.fourcc.to_le_bytes())
                    );
                    assert!(matches!(
                        (hdr, frame.color),
                        (true, FrameColor::Bt2020Pq(_)) | (false, FrameColor::Srgb)
                    ));
                    assert!(
                        frame.sequence > 0 && frame.timestamp_ns > 0 && !frame.planes.is_empty()
                    );
                    if check_snapshot {
                        verify_snapshot(frame, &mut first_snapshot.lock().unwrap());
                    }
                    assert!(
                        capture_trace
                            .lock()
                            .unwrap()
                            .insert(frame.sequence, frame.timestamp_ns)
                            .is_none()
                    );
                }
                Ok(frame)
            });
        })
        .expect("open the dedicated presenting Virtual Screen as its assigned service UID");

    let path = work.0.join(format!("capture.{extension}"));
    let mut output = Output::new(&path);
    let started = Instant::now();
    let deadline = started + SAMPLE;
    let interval = Duration::from_nanos(1_000_000_000 / 60);
    let mut next_tick = started;
    while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
        match capture.request_frame().unwrap().wait_timeout(remaining) {
            Ok(Some(units)) => {
                for unit in units {
                    output.push(unit, &acquired.lock().unwrap());
                }
            }
            Ok(None) => {
                for unit in encoder.poll().unwrap() {
                    output.push(unit, &acquired.lock().unwrap());
                }
                if !fixed_cadence {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            Err(LayerError::TimedOut(_)) => break,
            Err(error) => panic!("capture-to-encode failed: {error}"),
        }
        if fixed_cadence {
            next_tick += interval;
            let now = Instant::now();
            while next_tick < now {
                next_tick += interval;
            }
            thread::sleep(next_tick.saturating_duration_since(now));
        }
    }
    drop(capture);

    let deadline = Instant::now() + OUTPUT_TIMEOUT;
    loop {
        match encoder.drain().unwrap() {
            DrainResult::Output(unit) => output.push(unit, &acquired.lock().unwrap()),
            DrainResult::Pending => thread::sleep(Duration::from_millis(1)),
            DrainResult::Complete => break,
        }
        assert!(Instant::now() < deadline, "encoder drain did not settle");
    }
    assert_eq!(encoder.selected().unwrap(), backend);
    assert!(!audit.snapshot().unwrap().iter().any(|event| {
        matches!(event.decision, Decision::Reject | Decision::Terminate)
            || (event.target == active_id && matches!(event.decision, Decision::UseFallback { .. }))
    }));
    assert!(
        output.count >= minimum_fps * SAMPLE.as_secs(),
        "{} encoded frames in {SAMPLE:?}, expected at least {}",
        output.count,
        minimum_fps * SAMPLE.as_secs()
    );
    let frames = output.count;
    drop(output);
    check_decoding(&path, &extension, width, height, hdr, frames);
    println!("{backend} decoded {frames} frames from Virtual-{connector} in {SAMPLE:?}");
}

fn verify_snapshot(
    frame: &vibeshine_display_engine::capture::VirtualFrame,
    first: &mut Option<File>,
) {
    let [plane] = &frame.planes[..] else {
        panic!("the NVIDIA snapshot must use one native plane");
    };
    assert!(plane.acquire_fence.is_some());
    let fdinfo = fs::read_to_string(format!("/proc/self/fdinfo/{}", plane.dma_buf.as_raw_fd()))
        .expect("read snapshot DMA-BUF metadata");
    let field = |name| {
        fdinfo.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key == name).then_some(value.trim())
        })
    };
    assert_ne!(field("exp_name").unwrap(), "vibeshine_drm");
    assert_eq!(
        u32::from_str_radix(field("flags").unwrap(), 8).unwrap() & 3,
        0
    );
    let copy = File::from(plane.dma_buf.try_clone().unwrap());
    if let Some(first) = first {
        let identity = |file: &File| {
            let metadata = file.metadata().unwrap();
            (metadata.dev(), metadata.ino())
        };
        assert_ne!(
            identity(first),
            identity(&copy),
            "consumer still owns the first snapshot"
        );
    } else {
        *first = Some(copy);
    }
}

struct Output {
    file: File,
    last: (u64, u64),
    count: u64,
}

impl Output {
    fn new(path: &Path) -> Self {
        Self {
            file: File::create(path).unwrap(),
            last: (0, 0),
            count: 0,
        }
    }

    fn push(&mut self, unit: AccessUnit, acquired: &BTreeMap<u64, u64>) {
        assert!(!unit.bytes.is_empty());
        assert_eq!(acquired.get(&unit.sequence), Some(&unit.timestamp_ns));
        assert!(unit.sequence > self.last.0 && unit.timestamp_ns > self.last.1);
        assert!(self.count != 0 || unit.keyframe);
        self.file.write_all(&unit.bytes).unwrap();
        self.last = (unit.sequence, unit.timestamp_ns);
        self.count += 1;
    }
}

fn check_decoding(path: &Path, codec: &str, width: u32, height: u32, hdr: bool, frames: u64) {
    let format = if codec == "av1" { "obu" } else { codec };
    let decoded = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_frames",
            "-select_streams",
            "v:0",
            "-show_streams",
            "-of",
            "json",
            "-f",
            format,
        ])
        .arg(path)
        .output()
        .expect("run ffprobe from FFmpeg");
    assert!(
        decoded.status.success() && decoded.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    let details: Value = serde_json::from_slice(&decoded.stdout).unwrap();
    let stream = &details["streams"][0];
    assert_eq!(stream["nb_read_frames"], frames.to_string());
    assert_eq!(stream["codec_name"], codec);
    assert_eq!(stream["width"], width);
    assert_eq!(stream["height"], height);
    assert_eq!(stream["color_range"], "tv");
    assert_eq!(stream["pix_fmt"].as_str().unwrap().contains("10"), hdr);
    assert_eq!(
        stream["color_space"],
        if hdr { "bt2020nc" } else { "bt709" }
    );
    assert_eq!(
        stream["color_primaries"],
        if hdr { "bt2020" } else { "bt709" }
    );
    assert_eq!(
        stream["color_transfer"],
        if hdr { "smpte2084" } else { "bt709" }
    );
    assert!(
        Command::new("ffmpeg")
            .args(["-v", "error", "-xerror", "-f", format, "-i"])
            .arg(path)
            .args(["-map", "0:v:0", "-f", "null", "-"])
            .status()
            .expect("run independent FFmpeg decode")
            .success()
    );
}

fn setting(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name} for the dedicated test output"))
}

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let mut nonce = [0; 16];
        aws_lc_rs::rand::fill(&mut nonce).unwrap();
        let path = std::env::temp_dir().join(format!(
            "vibeshine-live-encoder-{}",
            data_encoding::HEXLOWER.encode(&nonce)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
