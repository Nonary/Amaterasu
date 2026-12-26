// Load the platform's Opus library without requiring development packages.
#![allow(unsafe_code)]

use super::{AudioProcessing, CHANNELS};
use libloading::Library;
use std::ffi::{c_int, c_void};
use std::io;
type Create = unsafe extern "C" fn(c_int, c_int, c_int, *mut c_int) -> *mut c_void;
type Ctl = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;
type Encode = unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut u8, c_int) -> c_int;
type Destroy = unsafe extern "C" fn(*mut c_void);
pub struct Encoder {
    state: *mut c_void,
    processing: Option<AudioProcessing>,
    encode: Encode,
    destroy: Destroy,
    _library: Library,
}
// The encoder moves to one capture thread and is never accessed concurrently.
unsafe impl Send for Encoder {}
impl Encoder {
    pub fn new(processing: Option<AudioProcessing>) -> io::Result<Self> {
        unsafe {
            let library = load_library().map_err(|_| io::Error::other("libopus is unavailable"))?;
            let create: Create = *library
                .get(b"opus_encoder_create\0")
                .map_err(|_| io::Error::other("libopus is incompatible"))?;
            let ctl: Ctl = *library
                .get(b"opus_encoder_ctl\0")
                .map_err(|_| io::Error::other("libopus is incompatible"))?;
            let encode: Encode = *library
                .get(b"opus_encode\0")
                .map_err(|_| io::Error::other("libopus is incompatible"))?;
            let destroy: Destroy = *library
                .get(b"opus_encoder_destroy\0")
                .map_err(|_| io::Error::other("libopus is incompatible"))?;
            let mut error = 0;
            let state = create(48_000, CHANNELS as c_int, 2051, &mut error); // restricted low delay
            if state.is_null() || error != 0 {
                return Err(io::Error::other("Opus encoder initialization failed"));
            }
            let result = Self {
                state,
                processing,
                encode,
                destroy,
                _library: library,
            };
            if ctl(state, 4002, 96_000 as c_int) != 0 || ctl(state, 4006, 0 as c_int) != 0 {
                return Err(io::Error::other("Opus encoder configuration failed"));
            }
            Ok(result)
        }
    }
    pub fn encode(&mut self, pcm: &mut [i16]) -> io::Result<Vec<u8>> {
        if let Some(processing) = &mut self.processing {
            processing.apply(pcm.as_chunks_mut::<CHANNELS>().0);
        }
        let mut packet = [0_u8; 1275];
        let length = unsafe {
            (self.encode)(
                self.state,
                pcm.as_ptr(),
                (pcm.len() / CHANNELS) as c_int,
                packet.as_mut_ptr(),
                packet.len() as c_int,
            )
        };
        if length != (pcm.len() / CHANNELS / 4) as c_int {
            return Err(io::Error::other("Opus produced an unexpected packet size"));
        }
        Ok(packet[..length as usize].to_vec())
    }
}
impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe { (self.destroy)(self.state) }
    }
}

#[cfg(target_os = "linux")]
unsafe fn load_library() -> Result<Library, libloading::Error> {
    unsafe { Library::new("libopus.so.0") }
}

#[cfg(windows)]
pub(super) unsafe fn load_library() -> Result<Library, libloading::Error> {
    use libloading::os::windows::{LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, Library as WinLibrary};
    // Search the executable directory, System32 and explicitly registered
    // DLL directories. The process working directory and PATH are excluded.
    unsafe {
        WinLibrary::load_with_flags("libopus-0.dll", LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)
            .map(Library::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keep one decoder alive across the permission change. A real listener
    /// retains its codec history, including lookahead from earlier packets.
    fn decode(samples: usize, packets: &[Vec<u8>]) -> Vec<i16> {
        // SAFETY: the loaded decoder and library outlive all calls. Each
        // output slice holds exactly two channels of the requested duration.
        unsafe {
            let library = load_library().unwrap();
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
            let decoder = create(48_000, 2, &mut error);
            assert_eq!(error, 0);
            assert!(!decoder.is_null());
            let mut pcm = vec![0i16; packets.len() * samples * CHANNELS];
            for (packet, output) in packets.iter().zip(pcm.chunks_exact_mut(samples * CHANNELS)) {
                assert_eq!(packet.len(), samples / 4);
                assert_eq!(
                    decode(
                        decoder,
                        packet.as_ptr(),
                        packet.len() as c_int,
                        output.as_mut_ptr(),
                        samples as c_int,
                        0
                    ),
                    samples as c_int
                );
            }
            destroy(decoder);
            pcm
        }
    }

    #[test]
    #[cfg_attr(windows, ignore = "requires libopus-0.dll beside the test executable")]
    fn opus_output_decodes_as_stereo_at_both_packet_durations() {
        for samples in [240, 480] {
            let mut encoder = Encoder::new(None).unwrap();
            let mut pcm: Vec<i16> = (0..samples * 2)
                .map(|i| if (i / 2) % 48 < 24 { 12000 } else { -12000 })
                .collect();
            let packet = encoder.encode(&mut pcm).unwrap();
            assert!(decode(samples, &[packet]).iter().any(|&s| s != 0));
        }
    }

    #[test]
    #[cfg_attr(windows, ignore = "requires libopus-0.dll beside the test executable")]
    fn stereo_levels_and_live_withdrawal_survive_real_opus_encoding() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        use vibeshine_sdk::{logging::Logger, session::processing::AudioPlan};
        for samples in [240, 480] {
            let active = Arc::new(AtomicBool::new(true));
            let lease = active.clone();
            let effect = AudioProcessing::new(
                AudioPlan::new(25, 100).unwrap(),
                move || lease.load(Ordering::Acquire),
                Logger::new(|_| Err(io::ErrorKind::BrokenPipe.into())),
            );
            let mut encoder = Encoder::new(Some(effect)).unwrap();
            let mut packets = Vec::new();
            for i in 0..80 {
                if i == 40 {
                    active.store(false, Ordering::Release);
                }
                let mut pcm = vec![0; samples * CHANNELS];
                for (frame, [l, r]) in pcm.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    let phase = std::f64::consts::TAU * (i * samples + frame) as f64 / 48000.0;
                    *l = ((phase * 440.0).sin() * 16000.) as i16;
                    *r = ((phase * 880.0).sin() * 16000.) as i16;
                }
                packets.push(encoder.encode(&mut pcm).unwrap());
            }
            let pcm = decode(samples, &packets);
            let stereo = pcm.as_chunks::<2>().0;
            let energy = |start: usize, channel: usize| {
                let window = &stereo[start * samples..(start + 30) * samples];
                (window
                    .iter()
                    .map(|s| f64::from(s[channel]).powi(2))
                    .sum::<f64>()
                    / window.len() as f64)
                    .sqrt()
            };
            // Exclude startup and the ten packets straddling the transition.
            for (channel, expected) in [(0, 0.25), (1, 1.0)] {
                let restored = energy(50, channel);
                assert!(restored > 9_000.);
                let ratio = energy(10, channel) / restored;
                eprintln!("samples={samples} channel={channel} attenuated/restored RMS={ratio:.4}");
                assert!((ratio - expected).abs() < 0.05);
            }
        }
    }
}
