//! Host-owned, fixed-origin Steam cover fetcher. Providers never receive network authority.
use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc, Condvar, Mutex,
        mpsc::{self, SyncSender},
    },
    time::{Duration, Instant},
};
use vibeshine::NetworkHost;
use vibeshine_sdk::library::{Artwork, ArtworkMime};

use crate::artwork::MAX_COVER_BYTES;

const ORIGIN: &str = "shared.fastly.steamstatic.com";
const WAIT: Duration = Duration::from_secs(3);
const DEADLINE: Duration = Duration::from_secs(8);
const RETRY: Duration = Duration::from_secs(15 * 60);
const MAX_CACHE: usize = 32;

const WORKERS: usize = 4;
const QUEUE: usize = 8;

struct Entry {
    until: Instant,
    artwork: Option<Artwork>,
    pending: bool,
}
struct Request {
    id: u32,
}
type SharedCache = Arc<(Mutex<BTreeMap<u32, Entry>>, Condvar)>;

/// A bounded worker pool and queue isolate callers from slow DNS and CDN requests.
/// Concurrent requests for the same ID share an attempt and its cached result.
pub struct SteamArtworkBroker {
    sender: SyncSender<Request>,
    cache: SharedCache,
    worker_started: bool,
}

impl SteamArtworkBroker {
    pub fn new(host: NetworkHost) -> Self {
        Self::with_fetch(move |id| fetch(&host, id))
    }

    pub(crate) fn with_fetch(
        fetcher: impl Fn(u32) -> io::Result<Artwork> + Send + Sync + 'static,
    ) -> Self {
        let (sender, receiver) = mpsc::sync_channel::<Request>(QUEUE);
        let receiver = Arc::new(Mutex::new(receiver));
        let fetcher = Arc::new(fetcher);
        let cache: SharedCache = Arc::new((Mutex::new(BTreeMap::new()), Condvar::new()));
        let mut started = 0;
        for index in 0..WORKERS {
            let receiver = receiver.clone();
            let fetcher = fetcher.clone();
            let cache = cache.clone();
            if std::thread::Builder::new()
                .name(format!("steam-artwork-{index}"))
                .spawn(move || {
                    loop {
                        let request = match receiver.lock() {
                            Ok(receiver) => receiver.recv(),
                            Err(_) => break,
                        };
                        let Ok(request) = request else { break };
                        let result =
                            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                fetcher(request.id)
                            })) {
                                Ok(Ok(artwork)) => Some(artwork),
                                Ok(Err(error)) => {
                                    warn(&error.to_string());
                                    None
                                }
                                Err(_) => {
                                    warn("The artwork worker could not process the response");
                                    None
                                }
                            };
                        if let Ok(mut entries) = cache.0.lock() {
                            if let Some(entry) = entries.get_mut(&request.id) {
                                entry.pending = false;
                                entry.until = Instant::now()
                                    + if result.is_some() {
                                        Duration::from_secs(24 * 60 * 60)
                                    } else {
                                        RETRY
                                    };
                                entry.artwork = result;
                            }
                            cache.1.notify_all();
                        }
                    }
                })
                .is_ok()
            {
                started += 1;
            }
        }
        if started != WORKERS {
            warn("One or more artwork workers could not be started");
        }
        Self {
            sender,
            cache,
            worker_started: started > 0,
        }
    }

    pub fn fetch(&self, id: u32) -> Option<Artwork> {
        self.fetch_wait(id, WAIT)
    }

    fn fetch_wait(&self, id: u32, wait: Duration) -> Option<Artwork> {
        if id == 0 || !self.worker_started {
            return None;
        }
        let deadline = Instant::now() + wait;
        let Ok(mut cache) = self.cache.0.lock() else {
            warn("The artwork cache was unavailable");
            return None;
        };
        if !cache
            .get(&id)
            .is_some_and(|entry| entry.pending || entry.until > Instant::now())
        {
            if cache.len() >= MAX_CACHE && !cache.contains_key(&id) {
                let oldest = cache
                    .iter()
                    .filter(|(_, entry)| !entry.pending)
                    .min_by_key(|(_, entry)| entry.until)
                    .map(|(id, _)| *id);
                if let Some(oldest) = oldest {
                    cache.remove(&oldest);
                } else {
                    warn("The artwork queue was full");
                    return None;
                }
            }
            cache.insert(
                id,
                Entry {
                    until: Instant::now(),
                    artwork: None,
                    pending: true,
                },
            );
            if self.sender.try_send(Request { id }).is_err() {
                // Congestion is not a CDN failure: allow an immediate later retry.
                cache.remove(&id);
                self.cache.1.notify_all();
                warn("The artwork queue was full or unavailable");
                return None;
            }
        }
        loop {
            let entry = cache.get(&id)?;
            if !entry.pending {
                return entry.artwork.clone();
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                warn("The artwork request exceeded its wait deadline");
                return None;
            };
            match self.cache.1.wait_timeout(cache, remaining) {
                Ok((guard, _)) => cache = guard,
                Err(_) => {
                    warn("The artwork cache was unavailable");
                    return None;
                }
            }
        }
    }
}

fn warn(reason: &str) {
    let _ = vibeshine_module_state::diagnostic_logger("steam-artwork").log_warning(
        "Steam cover download was unavailable",
        reason,
        "The local cover or placeholder remains in use",
    );
}

fn fetch(host: &NetworkHost, id: u32) -> io::Result<Artwork> {
    crate::https::get(
        host,
        crate::https::Request {
            owner: "steam-artwork",
            purpose: "Fetch Steam cover artwork",
            origin: ORIGIN,
            path: &format!("/store_item_assets/steam/apps/{id}/library_600x900_2x.jpg"),
            accept: "image/jpeg",
            limit: MAX_COVER_BYTES,
            timeout: DEADLINE,
            progress: None,
        },
        decode_artwork,
    )
}

fn decode_artwork(body: Vec<u8>) -> io::Result<Artwork> {
    let decoder = image::ImageReader::with_format(io::Cursor::new(&body), image::ImageFormat::Jpeg);
    let dimensions = decoder
        .into_dimensions()
        .map_err(|_| io::Error::other("Steam artwork was not a readable JPEG"))?;
    if dimensions.0 < 600
        || dimensions.1 < 900
        || dimensions.0 > 4096
        || dimensions.1 > 4096
        || u64::from(dimensions.0) * u64::from(dimensions.1) > 4_194_304
    {
        return Err(io::Error::other(
            "Steam artwork dimensions did not meet the supported limits",
        ));
    }
    let mut decoder =
        image::ImageReader::with_format(io::Cursor::new(&body), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(32 * 1024 * 1024);
    decoder.limits(limits);
    let image = decoder
        .decode()
        .map_err(|_| io::Error::other("Steam artwork JPEG could not be decoded"))?;
    if image.width() != dimensions.0 || image.height() != dimensions.1 {
        return Err(io::Error::other(
            "Steam artwork JPEG dimensions were inconsistent",
        ));
    }
    Ok(Artwork {
        bytes: body,
        mime: ArtworkMime::Jpeg,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::https::{granted_network, network_error, public_ip, transport_error};
    use image::ImageEncoder;
    use std::net::SocketAddr;
    use vibeshine_sdk::network::{NetworkError, Purpose};

    fn read_response(reader: &mut impl io::Read, deadline: Instant) -> io::Result<Artwork> {
        decode_artwork(crate::https::read_body(
            reader,
            deadline,
            MAX_COVER_BYTES,
            None,
        )?)
    }

    #[test]
    fn four_cold_covers_and_duplicate_callers_share_parallel_work() {
        let rendezvous = Arc::new((Mutex::new(false), Condvar::new()));
        let (started, arrivals) = mpsc::channel();
        let entered = Arc::new(Mutex::new(BTreeMap::<u32, usize>::new()));
        let gate = rendezvous.clone();
        let counts = entered.clone();
        let broker = Arc::new(SteamArtworkBroker::with_fetch(move |id| {
            *counts.lock().unwrap().entry(id).or_default() += 1;
            started.send(id).unwrap();
            let mut released = gate.0.lock().unwrap();
            while !*released {
                released = gate.1.wait(released).unwrap();
            }
            Ok(Artwork {
                bytes: vec![id as u8],
                mime: ArtworkMime::Jpeg,
            })
        }));
        let threads: Vec<_> = [1, 1, 2, 2, 3, 3, 4, 4]
            .into_iter()
            .map(|id| {
                let broker = broker.clone();
                std::thread::spawn(move || (id, broker.fetch_wait(id, Duration::from_secs(2))))
            })
            .collect();
        let received = (0..4)
            .filter(|_| arrivals.recv_timeout(Duration::from_secs(1)).is_ok())
            .count();
        *rendezvous.0.lock().unwrap() = true;
        rendezvous.1.notify_all();
        for thread in threads {
            let (id, art) = thread.join().unwrap();
            assert_eq!(art.unwrap().bytes, vec![id as u8]);
        }
        assert_eq!(
            received, 4,
            "four independent downloads must start concurrently"
        );
        assert_eq!(
            *entered.lock().unwrap(),
            BTreeMap::from([(1, 1), (2, 1), (3, 1), (4, 1)])
        );
    }

    #[test]
    fn queue_overload_does_not_negative_cache_and_recovers() {
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_gate = gate.clone();
        let (started, arrivals) = mpsc::channel();
        let broker = Arc::new(SteamArtworkBroker::with_fetch(move |id| {
            let _ = started.send(id);
            let mut released = worker_gate.0.lock().unwrap();
            while !*released {
                released = worker_gate.1.wait(released).unwrap();
            }
            Ok(Artwork {
                bytes: vec![id as u8],
                mime: ArtworkMime::Jpeg,
            })
        }));
        let spawn = |id| {
            let broker = broker.clone();
            std::thread::spawn(move || broker.fetch_wait(id, Duration::from_secs(3)))
        };
        let mut threads: Vec<_> = (1..=4).map(spawn).collect();
        let mut all_started = true;
        for _ in 0..4 {
            all_started &= arrivals.recv_timeout(Duration::from_secs(1)).is_ok();
        }
        threads.extend((5..=12).map(spawn));
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline && broker.cache.0.lock().unwrap().len() < 12 {
            std::thread::yield_now();
        }
        let saturated = broker.cache.0.lock().unwrap().len() == 12;
        let rejected = broker.fetch_wait(100, Duration::from_millis(20)).is_none();
        let no_negative = !broker.cache.0.lock().unwrap().contains_key(&100);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        for thread in threads {
            assert!(thread.join().unwrap().is_some());
        }
        assert!(all_started && saturated && rejected && no_negative);
        assert_eq!(broker.fetch(100).unwrap().bytes, vec![100]);
    }

    #[test]
    fn negative_cache_suppresses_repeat_then_recovers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let broker = SteamArtworkBroker::with_fetch(move |_| {
            if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(io::Error::other("Injected temporary failure"))
            } else {
                Ok(Artwork {
                    bytes: vec![1, 2, 3],
                    mime: ArtworkMime::Jpeg,
                })
            }
        });
        assert!(broker.fetch(620).is_none());
        assert!(broker.fetch(620).is_none());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        broker.cache.0.lock().unwrap().get_mut(&620).unwrap().until = Instant::now();
        assert!(broker.fetch(620).is_some());
        assert!(broker.fetch(620).is_some());
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn panicking_fetch_does_not_leave_a_permanent_pending_entry() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let broker = SteamArtworkBroker::with_fetch(move |_| {
            assert!(
                calls.fetch_add(1, Ordering::SeqCst) != 0,
                "injected worker panic"
            );
            Ok(Artwork {
                bytes: vec![1],
                mime: ArtworkMime::Jpeg,
            })
        });
        assert!(broker.fetch(620).is_none());
        broker.cache.0.lock().unwrap().get_mut(&620).unwrap().until = Instant::now();
        assert!(broker.fetch(620).is_some());
    }

    #[test]
    fn timed_out_request_populates_cache_when_worker_recovers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (release, gate) = mpsc::channel();
        let gate = Mutex::new(gate);
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let broker = SteamArtworkBroker::with_fetch(move |_| {
            calls.fetch_add(1, Ordering::SeqCst);
            gate.lock().unwrap().recv().unwrap();
            Ok(Artwork {
                bytes: vec![1, 2, 3],
                mime: ArtworkMime::Jpeg,
            })
        });
        assert!(broker.fetch_wait(620, Duration::from_millis(20)).is_none());
        assert!(broker.fetch_wait(620, Duration::from_millis(20)).is_none());
        assert_eq!(count.load(Ordering::SeqCst), 1);
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            let recovered = broker
                .cache
                .0
                .lock()
                .unwrap()
                .get(&620)
                .is_some_and(|entry| entry.artwork.is_some());
            if recovered {
                assert!(broker.fetch(620).is_some());
                return;
            }
            std::thread::yield_now();
        }
        panic!("recovered worker did not update cache");
    }

    #[test]
    fn network_failure_diagnostics_preserve_audit_id() {
        let message = network_error(NetworkError::Denied {
            reason: "AUTHORIZATION_DENIED",
            audit_id: 73,
        })
        .to_string();
        assert!(message.contains("AUTHORIZATION_DENIED"));
        assert!(message.contains("audit 73"));
        assert!(
            transport_error(io::Error::new(io::ErrorKind::TimedOut, "private detail"))
                .to_string()
                .contains("timed out")
        );
        assert!(
            transport_error(io::Error::new(
                io::ErrorKind::InvalidData,
                rustls::Error::General("private detail".into())
            ))
            .to_string()
            .contains("TLS")
        );
        for (response, expected) in [
            (
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".as_slice(),
                "404",
            ),
            (
                b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n",
                "limit",
            ),
        ] {
            let error = read_response(&mut &response[..], Instant::now() + WAIT)
                .err()
                .unwrap();
            assert!(error.to_string().contains(expected));
        }
    }

    #[test]
    #[ignore = "requires read-only HTTPS access to Steam's artwork CDN"]
    fn live_steam_artwork_and_audited_grant() {
        use std::num::NonZeroUsize;
        use vibeshine::{MemoryAuditRecorder, StderrEmergencyLog};
        let audit = Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(32).unwrap()));
        let host = NetworkHost::new(audit.clone(), Arc::new(StderrEmergencyLog));
        let result = SteamArtworkBroker::new(host).fetch(620);
        eprintln!(
            "Steam app 620 fetch: {}",
            match &result {
                Some(art) => format!("{} bytes", art.bytes.len()),
                None => "no image returned".to_owned(),
            }
        );
        let events = audit.snapshot().unwrap();
        eprintln!("Network audit entries: {}", events.len());
        assert!(events.iter().any(|event| {
            matches!(&event.evidence, vibeshine::Evidence::Host(vibeshine::HostEvidence::PluginNetwork {
                operation: vibeshine::PluginNetworkOperation::ConnectTcp { peer },
                finding: vibeshine::PluginNetworkFinding::GrantMatched, ..
            }) if peer.port() == 443 && public_ip(peer.ip()))
        }), "no granted Steam CDN connection was audited");
        assert!(result.is_some(), "Steam CDN fetch failed");
    }

    #[test]
    fn grant_is_limited_to_resolved_endpoint() {
        use std::num::NonZeroUsize;
        use vibeshine::{MemoryAuditRecorder, StderrEmergencyLog};
        let host = NetworkHost::new(
            Arc::new(MemoryAuditRecorder::new(NonZeroUsize::new(16).unwrap())),
            Arc::new(StderrEmergencyLog),
        );
        let address: SocketAddr = "1.1.1.1:443".parse().unwrap();
        let other: SocketAddr = "1.1.1.1:444".parse().unwrap();
        let network = granted_network(&host, "steam-artwork", &[address]);
        let purpose = Purpose::new("Fetch Steam cover artwork").unwrap();
        assert!(
            network
                .connect_tcp_with(address, &purpose, || Ok(Box::new(io::Cursor::new(
                    Vec::<u8>::new()
                ))))
                .is_ok()
        );
        let mut called = false;
        assert!(
            network
                .connect_tcp_with(other, &purpose, || {
                    called = true;
                    Err(io::ErrorKind::Other.into())
                })
                .is_err()
        );
        assert!(!called);
    }

    #[test]
    fn accepts_a_complete_full_size_jpeg() {
        let pixels = vec![0u8; 600 * 900 * 3];
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .write_image(&pixels, 600, 900, image::ExtendedColorType::Rgb8)
            .unwrap();
        let mut response =
            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", jpeg.len()).into_bytes();
        response.extend_from_slice(&jpeg);
        let art = read_response(&mut &response[..], Instant::now() + WAIT).unwrap();
        assert_eq!(art.bytes, jpeg);
        assert_eq!(art.mime, ArtworkMime::Jpeg);
        response.pop();
        assert!(read_response(&mut &response[..], Instant::now() + WAIT).is_err());
    }
    #[test]
    fn rejects_private_endpoints_and_untrusted_responses() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "169.254.1.1",
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
        ] {
            assert!(!public_ip(ip.parse().unwrap()));
        }
        assert!(public_ip("1.1.1.1".parse().unwrap()));
        for body in [
            b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\n".as_slice(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 999999999\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nbad",
        ] {
            assert!(read_response(&mut &body[..], Instant::now() + WAIT).is_err());
        }
    }
}
