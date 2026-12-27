//! Bounded PyroWave UDP calibration for a paired HTTPS peer.
//!
//! The HTTPS handler authenticates the peer and owns stream/probe exclusion.
//! This module never accepts a destination address from the request.
use std::{
    io,
    net::{IpAddr, SocketAddr, UdpSocket},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};
use vibeshine_sdk::logging::Logger;

const DURATION: Duration = Duration::from_secs(2);
const HANDSHAKE: Duration = Duration::from_millis(1500);
const RETRY: Duration = Duration::from_millis(1);
const SEND_BUFFER: usize = 4 * 1024 * 1024;

#[cfg(any(test, target_os = "linux"))]
fn send_buffer_limited(actual: Option<usize>) -> bool {
    // Linux reports twice the requested SO_SNDBUF for socket bookkeeping.
    actual.is_none_or(|size| size < SEND_BUFFER * 2)
}

fn configure_send_buffer(socket: &UdpSocket) -> bool {
    #[cfg(target_os = "linux")]
    {
        rustix::net::sockopt::set_socket_send_buffer_size(socket, SEND_BUFFER).is_ok()
            && !send_buffer_limited(rustix::net::sockopt::socket_send_buffer_size(socket).ok())
    }
    #[cfg(any(windows, target_os = "macos"))]
    {
        let socket = socket2::SockRef::from(socket);
        socket.set_send_buffer_size(SEND_BUFFER).is_ok()
            && socket
                .send_buffer_size()
                .is_ok_and(|size| size >= SEND_BUFFER)
    }
}

pub(super) fn is_no_buffers(error: &io::Error) -> bool {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let code = rustix::io::Errno::NOBUFS.raw_os_error();
    #[cfg(windows)]
    let code = windows_sys::Win32::Networking::WinSock::WSAENOBUFS;
    error.raw_os_error() == Some(code)
}

#[derive(Clone, Debug)]
pub(crate) struct ProbeRequest {
    pub kbps: u32,
    pub port: u16,
    pub packet_size: u16,
    pub token: String,
    pub handshake: bool,
    /// Zero means an evenly spaced probe instead of frame-shaped bursts.
    pub fps: u16,
    pub pace_kbps: u32,
}

impl ProbeRequest {
    pub fn validate(&self) -> io::Result<()> {
        let burst = self.fps != 0 || self.pace_kbps != 0;
        if !(5_000..=3_000_000).contains(&self.kbps)
            || self.port < 1024
            || !(256..=1392).contains(&self.packet_size)
            || self.token.len() != 32
            || !self
                .token
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || (burst
                && (!(10..=500).contains(&self.fps)
                    || self.pace_kbps < self.kbps
                    || self.pace_kbps > 9_999_999))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid UDP probe parameters",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ProbeResult {
    pub expected: u32,
    pub sent: u32,
    pub elapsed_ms: f64,
    pub send_retries: u32,
    pub last_send_error: i32,
}

fn check_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Acquire) {
        Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "UDP probe cancelled",
        ))
    } else {
        Ok(())
    }
}

fn wait_until(deadline: Instant, cancelled: &AtomicBool) -> io::Result<()> {
    loop {
        check_cancelled(cancelled)?;
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Ok(());
        };
        thread::sleep(remaining.min(Duration::from_millis(1)));
    }
}

/// Send probe datagrams to the authenticated peer. Handshake warmups are not
/// counted; only an exact token from that peer can choose the UDP return port.
pub(crate) fn run(
    request: &ProbeRequest,
    local: IpAddr,
    peer: IpAddr,
    cancelled: &AtomicBool,
    logger: &Logger,
    mut announce: impl FnMut(u16) -> io::Result<()>,
) -> io::Result<ProbeResult> {
    request.validate()?;
    check_cancelled(cancelled)?;
    if local.is_ipv4() != peer.is_ipv4() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "UDP address family mismatch",
        ));
    }
    let socket = UdpSocket::bind(SocketAddr::new(local, 0))?;
    socket.set_nonblocking(true)?;
    if !configure_send_buffer(&socket) {
        let _ = logger.log_warning(
            "PyroWave calibration send buffer is limited",
            "The operating system did not provide the requested UDP send buffer",
            "The probe continues but local send pressure may lower the measured result",
        );
    }
    let peer = SocketAddr::new(peer, request.port);
    let mut destination = peer;
    let token = request.token.as_bytes();
    if request.handshake {
        let _ = socket.send_to(token, peer);
        announce(socket.local_addr()?.port())?;
        let deadline = Instant::now() + HANDSHAKE;
        let mut next_warmup = Instant::now() + Duration::from_millis(100);
        let mut found = false;
        while Instant::now() < deadline {
            check_cancelled(cancelled)?;
            let mut hello = [0u8; 64];
            match socket.recv_from(&mut hello) {
                Ok((n, source))
                    if n == token.len()
                        && source.ip() == peer.ip()
                        && source.port() >= 1024
                        && &hello[..n] == token =>
                {
                    destination = source;
                    found = true;
                    break;
                }
                Ok(_) => {}
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::Interrupted
                            | io::ErrorKind::ConnectionRefused
                            | io::ErrorKind::ConnectionReset
                    ) => {}
                Err(error) => return Err(error),
            }
            let now = Instant::now();
            if now >= next_warmup {
                let _ = socket.send_to(token, peer);
                next_warmup = now + Duration::from_millis(100);
            }
            wait_until((now + Duration::from_millis(1)).min(deadline), cancelled)?;
        }
        if !found {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "The client did not complete the UDP handshake",
            ));
        }
    }
    let wire_bytes = u64::from(request.packet_size) + 134;
    let expected = (u64::from(request.kbps) * 2000 / (8 * wire_bytes)) as u32;
    let mut result = ProbeResult {
        expected,
        ..ProbeResult::default()
    };
    let mut packet = vec![0x5a; usize::from(request.packet_size) + 48];
    packet[..32].copy_from_slice(token);
    let physical_wire_bytes = packet.len() as u64 + 8 + if peer.is_ipv6() { 40 } else { 20 } + 38;
    let start = Instant::now();
    let cutoff = start + DURATION + Duration::from_millis(100);
    let mut seq = 0u32;
    {
        let mut send_to = |end: u32| -> io::Result<()> {
            while seq < end && Instant::now() <= cutoff {
                check_cancelled(cancelled)?;
                packet[32..36].copy_from_slice(&seq.to_be_bytes());
                let retry_until = Instant::now() + RETRY;
                let mut retried = false;
                loop {
                    match socket.send_to(&packet, destination) {
                        Ok(n) if n == packet.len() => {
                            result.sent += 1;
                            break;
                        }
                        Ok(_) => {
                            result.last_send_error = 0;
                            break;
                        }
                        Err(error) => {
                            result.last_send_error = error.raw_os_error().unwrap_or(0);
                            let retryable = matches!(
                                error.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                            ) || is_no_buffers(&error);
                            if !retryable || Instant::now() >= retry_until {
                                break;
                            }
                            if !retried {
                                result.send_retries += 1;
                                retried = true;
                            }
                            check_cancelled(cancelled)?;
                            thread::yield_now();
                        }
                    }
                }
                seq += 1;
            }
            Ok(())
        };
        if request.fps == 0 {
            for tick in 0..2000u64 {
                if Instant::now() > cutoff {
                    break;
                }
                wait_until(start + Duration::from_millis(tick), cancelled)?;
                send_to((u64::from(expected) * (tick + 1) / 2000) as u32)?;
            }
        } else {
            let frames = u64::from(request.fps) * 2;
            let group = (u64::from(request.pace_kbps) * 1000 / 8 / 1000 / physical_wire_bytes)
                .max(1) as u32;
            for frame in 0..frames {
                if Instant::now() > cutoff {
                    break;
                }
                let frame_start = start + Duration::from_nanos(2_000_000_000 * frame / frames);
                let frame_end = (u64::from(expected) * (frame + 1) / frames) as u32;
                let mut quantum = 0u64;
                // send_to owns the sequence counter, so use a separate target count.
                let frame_begin = (u64::from(expected) * frame / frames) as u32;
                let mut target = frame_begin;
                while target < frame_end && Instant::now() <= cutoff {
                    wait_until(frame_start + Duration::from_millis(quantum), cancelled)?;
                    target = target.saturating_add(group).min(frame_end);
                    send_to(target)?;
                    quantum += 1;
                }
            }
        }
    }
    wait_until(start + DURATION, cancelled)?;
    result.elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> ProbeRequest {
        ProbeRequest {
            kbps: 5000,
            port: 1024,
            packet_size: 1392,
            token: "0123456789abcdef0123456789abcdef".into(),
            handshake: false,
            fps: 0,
            pace_kbps: 0,
        }
    }
    #[test]
    fn validates_all_limits_and_requires_complete_burst_pair() {
        let r = request();
        assert!(r.validate().is_ok());
        for bad in [
            ProbeRequest {
                kbps: 4999,
                ..r.clone()
            },
            ProbeRequest {
                port: 1023,
                ..r.clone()
            },
            ProbeRequest {
                packet_size: 1393,
                ..r.clone()
            },
            ProbeRequest {
                token: "ABCDEF0123456789abcdef0123456789".into(),
                ..r.clone()
            },
            ProbeRequest {
                fps: 60,
                ..r.clone()
            },
            ProbeRequest {
                fps: 60,
                pace_kbps: 4999,
                ..r.clone()
            },
        ] {
            assert_eq!(
                bad.validate().unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        assert!(
            ProbeRequest {
                fps: 60,
                pace_kbps: 5000,
                ..r
            }
            .validate()
            .is_ok()
        );
    }
    #[test]
    fn cancelled_probe_starts_no_sender() {
        let r = request();
        assert_eq!(
            run(
                &r,
                "127.0.0.1".parse().unwrap(),
                "127.0.0.1".parse().unwrap(),
                &AtomicBool::new(true),
                &Logger::stderr("probe-test"),
                |_| Ok(())
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::Interrupted
        );
    }

    #[test]
    fn linux_send_buffer_cap_is_checked_against_doubled_reported_size() {
        assert!(!send_buffer_limited(Some(8 * 1024 * 1024)));
        assert!(send_buffer_limited(Some(4 * 1024 * 1024)));
        assert!(send_buffer_limited(None));
    }

    #[test]
    fn handshake_probe_uses_the_authenticated_receiver_and_wire_geometry() {
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let r = ProbeRequest {
            port: client.local_addr().unwrap().port(),
            handshake: true,
            ..request()
        };
        let result = run(
            &r,
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".parse().unwrap(),
            &AtomicBool::new(false),
            &Logger::stderr("probe-test"),
            |port| {
                client.send_to(r.token.as_bytes(), ("127.0.0.1", port))?;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(result.expected, 5000 * 2000 / (8 * (1392 + 134)));
        assert!(result.sent > 0 && result.sent <= result.expected);
        assert!(result.elapsed_ms >= 2000.0);
        let mut bytes = [0; 1440];
        let mut got_packet = false;
        for _ in 0..4 {
            let (size, _) = client.recv_from(&mut bytes).unwrap();
            if size == 1440 {
                assert_eq!(&bytes[..32], r.token.as_bytes());
                assert_eq!(u32::from_be_bytes(bytes[32..36].try_into().unwrap()), 0);
                got_packet = true;
                break;
            }
        }
        assert!(got_packet);
    }
}
