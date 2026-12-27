//! The worker supplies coefficients at PLAY. Only host code touches pixels.
//! GPU constants are folded at open. CPU hooks run outside submit retries.
use super::Bindings;
use vibeshine_sdk::{
    encoder::{
        ColorSpace, CpuFrame, EncoderConfig, EncoderFrame, EncoderHooks, FrameKind, PixelFormat,
        TuningValue,
    },
    lifecycle::ProviderContext,
    logging::Logger,
    session::ColorMatrix,
};

impl Bindings {
    /// Decide once using the actual source and HDR policy, including on retry.
    /// A GPU pass consumes tuning. A CPU pass consumes the returned plan.
    pub(in crate::moonlight) fn prepare_color(
        &self,
        config: &mut EncoderConfig,
        logger: &Logger,
    ) -> Option<ColorMatrix> {
        let matrix = self.bound.as_ref()?.color?;
        if matrix == ColorMatrix::IDENTITY {
            return None;
        }
        let reason = if config.color.hdr.is_some()
            || matches!(
                config.color.space,
                ColorSpace::Bt2020Pq | ColorSpace::Bt2020
            )
            || matches!(
                config.tuning.get("rtx_hdr_active"),
                Some(TuningValue::Bool(true))
            ) {
            "The assigned color plan is limited to standard dynamic range"
        } else {
            match config.input {
                FrameKind::Cpu(PixelFormat::Rgba8 | PixelFormat::Bgra8) => return Some(matrix),
                #[cfg(target_os = "linux")]
                FrameKind::DmaBuf => {
                    matrix.write_tuning(&mut config.tuning);
                    return None;
                }
                _ => "This capture format has no compatible in-place conversion",
            }
        };
        bypass(logger, reason);
        None
    }

    pub(in crate::moonlight) fn picture_encoder(
        &self,
        context: &ProviderContext,
        matrix: Option<ColorMatrix>,
    ) -> EncoderHooks {
        let mut hooks = self.encoder(context);
        if let Some(matrix) = matrix {
            let logger = context.logger().clone();
            let pixels = Pixels::compile(matrix);
            let mut warned = false;
            hooks.push_named("vibeshine.frame-plan", move |mut frame, next, _| {
                let applied = if let EncoderFrame::Cpu(cpu) = &mut frame {
                    transform(cpu, &pixels)
                } else {
                    false
                };
                if !applied && !warned {
                    bypass(
                        &logger,
                        "The captured frame layout or color differs from the approved SDR input",
                    );
                    warned = true;
                }
                next.call(frame)
            });
        }
        hooks
    }
}

fn bypass(logger: &Logger, reason: &str) {
    let _ = logger.log_warning(
        "Skipped a cosmetic frame plan",
        reason,
        "The encoder receives the original colors",
    );
}

// Tints and independent channel curves can be evaluated once per input code.
// Mixing primaries still uses the SDK's exact fixed-point calculation.
pub(super) enum Pixels {
    Independent(Box<[[u8; 3]; 256]>),
    Mixed(ColorMatrix),
}

impl Pixels {
    pub(super) fn compile(matrix: ColorMatrix) -> Self {
        let independent = matrix
            .rows()
            .iter()
            .enumerate()
            .all(|(i, row)| row[..3].iter().enumerate().all(|(j, &c)| i == j || c == 0));
        if independent {
            Self::Independent(Box::new(std::array::from_fn(|code| {
                matrix.apply_rgb([code as u16; 3], 255).map(|c| c as u8)
            })))
        } else {
            Self::Mixed(matrix)
        }
    }
}

pub(super) fn transform(frame: &mut CpuFrame, pixels: &Pixels) -> bool {
    if frame.color.is_some_and(|c| {
        c.hdr.is_some() || matches!(c.space, ColorSpace::Bt2020Pq | ColorSpace::Bt2020)
    }) || frame.validate().is_err()
    {
        return false;
    }
    let (red, blue) = match frame.format {
        PixelFormat::Rgba8 => (0, 2),
        PixelFormat::Bgra8 => (2, 0),
        _ => return false,
    };
    let plane = frame.planes[0];
    for row in frame.bytes[plane.offset..]
        .chunks_mut(plane.stride)
        .take(frame.height as usize)
    {
        let row = row[..frame.width as usize * 4].as_chunks_mut::<4>().0;
        let matrix = match pixels {
            Pixels::Independent(lut) => {
                for pixel in row {
                    pixel[red] = lut[pixel[red] as usize][0];
                    pixel[1] = lut[pixel[1] as usize][1];
                    pixel[blue] = lut[pixel[blue] as usize][2];
                }
                continue;
            }
            Pixels::Mixed(matrix) => matrix,
        };
        for pixel in row {
            let [r, g, b] = matrix.apply_rgb(
                [pixel[red].into(), pixel[1].into(), pixel[blue].into()],
                255,
            );
            pixel[red] = r as u8;
            pixel[1] = g as u8;
            pixel[blue] = b as u8;
        }
    }
    true
}
