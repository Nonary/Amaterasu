//! Standard absolute mouse input must use the display admitted for this
//! session. Reject stale IDs instead of silently switching to the main screen.
use crate::capture::CaptureOutput;
use crate::client::pointer::{Contact, Output, Phase};
use std::io;
use vibeshine_sdk::logging::Logger;

pub(super) fn available() -> bool {
    // This flag advertises native touch and pen, independent of the mouse.
    false
}

pub(super) struct Desktop(Option<CaptureOutput>);

impl Desktop {
    pub(super) fn new(_: Logger, monitor: Option<CaptureOutput>) -> Self {
        Self(monitor)
    }
}

impl Output for Desktop {
    fn position(&mut self, x: u16, y: u16) -> io::Result<()> {
        let pinned = self.0.ok_or(io::ErrorKind::NotConnected)?;
        if CaptureOutput::select(Some(pinned.display_id)).ok() != Some(pinned) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "The selected macOS display changed or disconnected",
            ));
        }
        vibeshine_input_devices::position_on_display(pinned.display_id, x, y)
    }

    fn frame(&mut self, _: &[Option<Contact>], _: usize, _: Phase) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
