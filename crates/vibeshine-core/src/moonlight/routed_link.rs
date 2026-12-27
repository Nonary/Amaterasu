//! Resolve the outbound route without transmitting and report only physical
//! full-duplex Ethernet capacity. Unknown or ambiguous routes return zero.
use std::{
    net::IpAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

#[cfg(target_os = "linux")]
use std::{
    net::{SocketAddr, UdpSocket},
    path::Path,
};

#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn routed_link_bps(_: IpAddr, _: IpAddr) -> u64 {
    0
}

#[cfg(target_os = "linux")]
fn normalize(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        other => other,
    }
}

#[cfg(target_os = "linux")]
fn speed(root: &Path, name: &str) -> u64 {
    // Interface names come from the OS, nevertheless never permit path traversal.
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return 0;
    }
    let path = root.join(name);
    if !path.join("device").exists()
        || path.join("wireless").exists()
        || path.join("phy80211").exists()
    {
        return 0;
    }
    let read = |part: &str| std::fs::read_to_string(path.join(part)).unwrap_or_default();
    if read("type").trim() != "1" || read("duplex").trim() != "full" {
        return 0;
    }
    read("speed")
        .trim()
        .parse::<u64>()
        .ok()
        .filter(|v| (1..=400_000).contains(v))
        .unwrap_or(0)
        * 1_000_000
}

/// Does not transmit any packets. No matching physical route means unknown.
#[cfg(target_os = "linux")]
pub(crate) fn routed_link_bps(source: IpAddr, peer: IpAddr) -> u64 {
    let source = normalize(source);
    let peer = normalize(peer);
    if source.is_ipv4() != peer.is_ipv4() || peer.is_loopback() || peer.is_unspecified() {
        return 0;
    }
    let bind = SocketAddr::new(source, 0);
    let Ok(socket) = UdpSocket::bind(bind) else {
        return 0;
    };
    if socket.connect(SocketAddr::new(peer, 9)).is_err() {
        return 0;
    }
    let Ok(local) = socket.local_addr() else {
        return 0;
    };
    let Ok(interfaces) = if_addrs::get_if_addrs() else {
        return 0;
    };
    let local = normalize(local.ip());
    let mut matches = interfaces.into_iter().filter(|entry| {
        normalize(entry.ip()) == local
            && entry.is_oper_up()
            && !entry.is_loopback()
            && !entry.is_p2p()
    });
    let Some(interface) = matches.next() else {
        return 0;
    };
    if matches.next().is_some() {
        return 0;
    }
    speed(Path::new("/sys/class/net"), &interface.name)
}

/// Refresh outside the media loop: an unavailable sysfs or route never blocks
/// delivery. Closing the owner signals retirement without joining a stalled OS call.
pub(super) struct LinkRefresh {
    bps: Arc<AtomicU64>,
    stop: mpsc::Sender<()>,
}

static REFRESH_ACTIVE: AtomicBool = AtomicBool::new(false);

struct RefreshLease;
impl Drop for RefreshLease {
    fn drop(&mut self) {
        REFRESH_ACTIVE.store(false, Ordering::Release);
    }
}

impl LinkRefresh {
    pub(super) fn start(source: IpAddr, peer: IpAddr, initial_bps: u64) -> std::io::Result<Self> {
        if REFRESH_ACTIVE
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "Previous route refresh is still retiring",
            ));
        }
        // The lease is dropped both on thread exit and if spawning fails.
        let lease = RefreshLease;
        let bps = Arc::new(AtomicU64::new(initial_bps));
        let output = Arc::clone(&bps);
        let (stop, cancel) = mpsc::channel();
        std::thread::Builder::new()
            .name("pyrowave-link-refresh".into())
            .spawn(move || {
                let _lease = lease;
                while matches!(
                    cancel.recv_timeout(Duration::from_secs(2)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    output.store(routed_link_bps(source, peer), Ordering::Relaxed);
                }
            })?;
        Ok(Self { bps, stop })
    }

    pub(super) fn bps(&self) -> u64 {
        self.bps.load(Ordering::Relaxed)
    }
}

impl Drop for LinkRefresh {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;
    #[test]
    fn physical_full_duplex_speed_only() {
        let dir = std::env::temp_dir().join(format!("vibeshine-link-{}", std::process::id()));
        let dev = dir.join("eth-test");
        std::fs::create_dir_all(dev.join("device")).unwrap();
        for (name, value) in [("type", "1"), ("duplex", "full"), ("speed", "2500")] {
            std::fs::write(dev.join(name), value).unwrap();
        }
        assert_eq!(speed(&dir, "eth-test"), 2_500_000_000);
        std::fs::write(dev.join("duplex"), "half").unwrap();
        assert_eq!(speed(&dir, "eth-test"), 0);
        std::fs::write(dev.join("duplex"), "full").unwrap();
        std::fs::create_dir(dev.join("wireless")).unwrap();
        assert_eq!(speed(&dir, "eth-test"), 0);
        assert_eq!(speed(&dir, "../etc"), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn loopback_and_mapped_addresses_do_not_claim_physical_link() {
        assert_eq!(
            normalize(Ipv6Addr::LOCALHOST.into()),
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        );
        assert_eq!(
            routed_link_bps("127.0.0.1".parse().unwrap(), "127.0.0.1".parse().unwrap()),
            0
        );
    }

    #[test]
    fn refresh_exposes_initial_result_and_retires_without_waiting() {
        let refresh = LinkRefresh::start(
            "127.0.0.1".parse().unwrap(),
            "127.0.0.1".parse().unwrap(),
            1_000_000_000,
        )
        .unwrap();
        assert_eq!(refresh.bps(), 1_000_000_000);
        let start = std::time::Instant::now();
        drop(refresh);
        assert!(start.elapsed() < Duration::from_millis(250));
    }
}
