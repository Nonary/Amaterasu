//! Session-scoped Moonlight control and RTSP AES-GCM envelopes.
mod control;
mod envelope;
mod rtsp;

pub use control::{ControlOpener, ControlSealer};
pub use envelope::Direction;
pub use rtsp::{RtspOpener, RtspSealer, encrypted_rtsp_frame_length};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CryptoError {
    InvalidPacketSize,
    NonceExhausted,
    EncryptionFailed,
    AuthenticationFailed,
    InvalidEnvelope,
    UnsupportedProfile,
    ReplayRejected,
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Moonlight encryption: {self:?}")
    }
}

impl std::error::Error for CryptoError {}
