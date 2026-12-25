//! Loopback helpers for the nonblocking SDK listener.
use std::{net::SocketAddr, time::Duration};
use vibeshine::{
    GovernedRtspServer, ManagedTarget, RtspExchangeCodec, RtspExchangeReply, RtspRefusal,
};
use vibeshine_sdk::{network::NetworkResult, rtsp::RtspRequest};

pub const CLIENT_TIMEOUT: Duration = Duration::from_secs(2);

// A successful client connect does not guarantee the nonblocking server
// already has a queued peer. Wait only on an empty poll, never on denial.
pub fn wait_for_peer<T>(mut poll: impl FnMut() -> NetworkResult<Option<T>>) -> NetworkResult<T> {
    let deadline = std::time::Instant::now() + CLIENT_TIMEOUT;
    loop {
        if let Some(peer) = poll()? {
            return Ok(peer);
        }
        assert!(
            std::time::Instant::now() < deadline,
            "loopback peer timed out"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

// serve_exchange reports Ok(false) only when accept would block. Retain
// both one-shot callbacks across those empty polls. Never repeat a handler
// or retry a completed or denied exchange.
pub fn serve_pending(
    server: &GovernedRtspServer,
    codec: impl FnOnce(SocketAddr) -> Result<Box<dyn RtspExchangeCodec>, RtspRefusal>,
    handler: impl FnOnce(
        SocketAddr,
        &RtspRequest,
        ManagedTarget,
    ) -> Result<RtspExchangeReply, RtspRefusal>,
) -> NetworkResult<bool> {
    let mut codec = Some(codec);
    let mut handler = Some(handler);
    wait_for_peer(|| {
        let served = server.serve_exchange(
            |peer| codec.take().expect("one peer")(peer),
            |peer, request, target| handler.take().expect("one exchange")(peer, request, target),
        )?;
        Ok(served.then_some(true))
    })
}
