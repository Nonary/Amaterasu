//! Run serially with VIBESHINE_NVENC_RENDER_NODE set to the NVIDIA node.
//! Use a release build and --ignored --nocapture for the timing comparison.
use super::*;
use std::time::Instant;
use vibeshine_sdk::encoder::{AccessUnit, ColorRange};
use vibeshine_sdk::session::ColorMatrix;

fn fixture(width: u32, height: u32) -> (String, EncoderConfig) {
    let node = std::env::var("VIBESHINE_NVENC_RENDER_NODE").expect("set the NVIDIA render node");
    let source = std::env::var("VIBESHINE_NVENC_SOURCE_NODE").unwrap_or_else(|_| node.clone());
    let mut config = EncoderConfig::new(
        Codec::H264,
        width,
        height,
        FrameRate {
            numerator: 120,
            denominator: 1,
        },
        20_000_000,
        FrameKind::DmaBuf,
    );
    config.adapter = Some(node);
    config.color.space = ColorSpace::Bt709;
    config.color.range = ColorRange::Limited;
    (source, config)
}

fn red_tint(config: &mut EncoderConfig) {
    ColorMatrix::new([[500, 0, 0, 500], [0, 500, 0, 0], [0, 0, 500, 0]])
        .unwrap()
        .write_tuning(&mut config.tuning);
}

fn check_bars(unit: &AccessUnit, config: &EncoderConfig, padded: bool, black_lut: bool) {
    assert!(unit.keyframe);
    let planar = config.chroma == Chroma::Yuv444;
    let (decoded, scale) = if config.bit_depth == BitDepth::Ten {
        let format = if planar { "yuv444p10le" } else { "yuv420p10le" };
        (decode("hevc", format, &unit.bytes), 4)
    } else {
        (decode("h264", "yuv420p", &unit.bytes), 1)
    };
    let (width, height) = (config.width as usize, config.height as usize);
    let sample = |index: usize| -> i32 {
        if scale == 1 {
            i32::from(decoded[index])
        } else {
            i32::from(u16::from_le_bytes(
                decoded[index * 2..index * 2 + 2].try_into().unwrap(),
            ))
        }
    };
    let check = |x, y, expected: [i32; 3]| {
        let div = if planar { 1 } else { 2 };
        let u = height * width + (y / div) * (width / div) + x / div;
        let actual = [
            sample(y * width + x),
            sample(u),
            sample(u + height * width / (div * div)),
        ];
        let expected = expected.map(|code| code * scale);
        assert!(
            actual
                .iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() <= 5 * scale),
            "({x}, {y}) expected {expected:?}, decoded {actual:?}"
        );
    };
    // Independent BT.709 limited-range reference for black, red, blue,
    // white. The enabled case mixes every input with 50% solid red.
    let bars = if black_lut {
        [[39, 115, 184]; 4]
    } else if ColorMatrix::from_tuning(&config.tuning).is_some() {
        [
            [39, 115, 184],
            [63, 102, 240],
            [47, 171, 179],
            [149, 115, 184],
        ]
    } else {
        [
            [16, 128, 128],
            [63, 102, 240],
            [32, 240, 118],
            [235, 128, 128],
        ]
    };
    for (i, expected) in bars.into_iter().enumerate() {
        check(width / 2, (2 * i + 1) * height / 8, expected);
    }
    if padded {
        check(32, height / 2, [0, 128, 128]);
    }
}

fn submit(session: &mut dyn EncoderSession, frame: DmaBufFrame) {
    assert!(matches!(
        session.submit(EncoderFrame::DmaBuf(frame)).unwrap(),
        SubmitResult::Accepted
    ));
}

#[test]
#[ignore = "requires an NVIDIA CUDA device, a DRM source renderer and FFmpeg"]
fn decoded_scaled_sdr_effect_keeps_padding_neutral_across_gpu_and_staged_routes() {
    let (source, mut config) = fixture(WIDTH, HEIGHT);
    red_tint(&mut config);
    use vibeshine_sdk::stream::dmabuf::{GammaLut, GammaLutSource};
    for (ten_bit, staged, planar) in [
        (false, false, false),
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        if planar {
            config.chroma = Chroma::Yuv444;
        }
        if ten_bit {
            config.codec = Codec::Hevc;
            config.bit_depth = BitDepth::Ten;
        }
        let scope = ProviderScope::new(Logger::stderr("nvenc-color"));
        let mut session = Session::open(ID, &config, &scope.context()).unwrap();
        if staged {
            session.device.as_mut().unwrap().gpu = Some(Err(Error::new(
                Kind::Unsupported,
                "Synthetic device lacks CUDA graphics interoperability",
            )));
        }
        for black_lut in [false, true] {
            let mut frame = test_frame(&source, false);
            if black_lut {
                // All calibrated samples become black. A bias applied before
                // calibration would disappear, leaving no red in the decode.
                frame.gamma_lut = Some(
                    GammaLut::new(
                        GammaLutSource {
                            drm_card: 0,
                            crtc_id: 7,
                            blob_id: 45,
                        },
                        vec![[0; 3]; 2],
                    )
                    .unwrap(),
                );
                frame.sequence += 1;
                frame.timestamp_ns += 1;
                session.control(EncoderControl::RequestKeyframe).unwrap();
            }
            let timing = (frame.sequence, frame.timestamp_ns);
            submit(&mut session, frame);
            let unit = session.poll().unwrap().unwrap();
            assert_eq!((unit.sequence, unit.timestamp_ns), timing);
            let route = session.device.as_ref().unwrap().route.unwrap();
            assert_eq!(route == DmaPath::Staged, staged);
            if ten_bit && !staged && !planar {
                assert_eq!(route, DmaPath::GlP010);
            }
            check_bars(&unit, &config, true, black_lut);
        }
    }
}

#[cfg(vibeshine_ffmpeg)]
#[test]
#[ignore = "requires a DRM source renderer, FFmpeg and the selected encoder devices"]
fn decoded_ffmpeg_sdr_effect_on_dma_buf() {
    use crate::FfmpegProvider;
    use vibeshine_sdk::encoder::{DrainResult, EncoderProvider};
    let (source, mut config) = fixture(WIDTH, HEIGHT);
    red_tint(&mut config);
    for backend in [
        "software",
        #[cfg(vibeshine_ffmpeg_cuda)]
        "nvenc_legacy",
    ] {
        let scope = ProviderScope::new(Logger::stderr("ffmpeg-color"));
        let mut session = FfmpegProvider::for_backends(&["software", "nvenc_legacy"])
            .open(backend, &config, &scope.context())
            .unwrap();
        submit(&mut *session, test_frame(&source, false));
        let start = Instant::now();
        let unit = loop {
            match session.drain().unwrap() {
                DrainResult::Output(unit) => break unit,
                DrainResult::Complete => panic!("{backend} dropped the first packet"),
                DrainResult::Pending => {
                    assert!(start.elapsed().as_secs() < 2);
                    std::thread::yield_now();
                }
            }
        };
        assert_eq!((unit.sequence, unit.timestamp_ns), (7, 1234));
        check_bars(&unit, &config, false, false);
    }
}

#[test]
#[ignore = "release comparison on an idle NVIDIA CUDA device with FFmpeg"]
fn compare_sdr_effect_submit_to_packet() {
    const WARMUP: usize = 60;
    const COUNT: usize = 600;
    let (source, base) = fixture(1920, 1080);
    let lease = test_frame_at(&source, false, base.width, base.height, |c| c);
    for pair in 0..5 {
        for enabled in [pair % 2 == 1, pair % 2 == 0] {
            let mut config = base.clone();
            if enabled {
                red_tint(&mut config);
            }
            let scope = ProviderScope::new(Logger::stderr("nvenc-color-benchmark"));
            let start = Instant::now();
            let mut session = Session::open(ID, &config, &scope.context()).unwrap();
            let open_us = start.elapsed().as_micros();
            let mut first = None;
            let mut timings = Vec::with_capacity(COUNT + WARMUP);
            for i in 0..WARMUP + COUNT {
                // The source is static. Give each submission its own lease
                // and exclude fixture generation and decoding from timings.
                let mut frame = crate::linux_cuda::duplicate_frame(&lease).unwrap();
                let sequence = i as u64;
                let timestamp = sequence * 1_000_000_000 / 120;
                frame.sequence = sequence;
                frame.timestamp_ns = timestamp;
                let start = Instant::now();
                submit(&mut session, frame);
                let unit = session.poll().unwrap().unwrap();
                timings.push(start.elapsed().as_nanos());
                assert_eq!((unit.sequence, unit.timestamp_ns), (sequence, timestamp));
                assert!(matches!(
                    session.device.as_ref().unwrap().route,
                    Some(DmaPath::Gl | DmaPath::Direct)
                ));
                if i == 0 {
                    first = Some(unit);
                }
            }
            let route = session.device.as_ref().unwrap().route.unwrap();
            drop(session);
            check_bars(&first.unwrap(), &config, false, false);
            println!(
                "NVENC_EFFECT pair={pair} enabled={enabled} route={route:?} open_us={open_us} first_ns={} samples_ns={:?}",
                timings[0],
                &timings[WARMUP..]
            );
        }
    }
}
