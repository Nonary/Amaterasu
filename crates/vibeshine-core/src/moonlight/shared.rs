//! Transport isolation for additional viewers, Remote Monitor and Remote Input.
//! Only the primary channel owns the application and retained player-one route.
//! Private monitor channels own their displays independently.
//! Every channel owns its own keys, RTSP negotiation and three media sockets.
use super::*;

pub(super) struct Channel {
    pub(super) slot: Mutex<Option<Launch>>,
    pub(super) ports: [u16; 3],
    pub(super) sockets: Arc<Sockets>,
    pub(super) logger: Logger,
}

impl Channel {
    pub(super) fn new(sockets: Arc<Sockets>, ports: [u16; 3], logger: Logger) -> Self {
        Self {
            slot: Mutex::new(None),
            ports,
            sockets,
            logger,
        }
    }

    pub(super) fn lock(&self) -> MutexGuard<'_, Option<Launch>> {
        let mut slot = self.slot.lock().unwrap_or_else(|error| error.into_inner());
        if slot
            .as_ref()
            .is_some_and(|launch| launch.pending() && Instant::now() >= launch.expires)
        {
            *slot = None;
            vibeshine::plugin_cleanup::warn_within(
                &self.logger,
                "The paired client did not finish RTSP negotiation before the deadline",
                "Moonlight launch expired",
                "The host released the pending launch so another client can connect",
                Duration::ZERO,
            );
        }
        slot
    }
}

const MAX_ADDITIONAL: usize = 3;

// Keep ordinary viewers within a predictable firewall range on a fixed
// listener. Binding, rather than channel count, handles out-of-order exits.
fn additional_sockets(ip: IpAddr, primary: [u16; 3], logger: &Logger) -> io::Result<Sockets> {
    let [audio, video, control] = primary;
    if video != 0 && video.checked_add(1) == Some(control) && video.checked_add(2) == Some(audio) {
        for index in 1..=MAX_ADDITIONAL as u16 {
            let offset = 3 * index;
            let Some(next) = audio.checked_add(offset) else {
                break;
            };
            match Sockets::bind(ip, [next, video + offset, control + offset]) {
                Ok(sockets) => return Ok(sockets),
                Err(_) => continue,
            }
        }
        let _ = logger.log_warning(
            "Additional Moonlight media ports unavailable",
            "No complete port group adjacent to the primary stream could be bound",
            "The host tries dynamic UDP ports which may require separate firewall access",
        );
    }
    Sockets::bind(ip, [0; 3])
}

impl Sessions {
    pub(super) fn channels(&self) -> Vec<Arc<Channel>> {
        let mut channels = vec![self.primary.clone()];
        channels.extend(
            self.additional
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .iter()
                .cloned(),
        );
        channels
    }

    // The client opens a new TCP connection for each encrypted transaction.
    // At most one pending launch per peer IP may own its next transaction.
    pub(super) fn pending_channel(&self, peer: IpAddr) -> Result<Arc<Channel>, RtspRefusal> {
        self.channels()
            .into_iter()
            .find(|channel| pending_launch(channel.lock().as_ref(), peer).is_ok())
            .ok_or(RtspRefusal::Unauthorized(
                "No authorized pending launch for the RTSP peer",
            ))
    }
}

/// Kept by the original game, including pauses and reattachments. A viewer
/// only borrows the lifetime token. It cannot transfer ownership of a game.
#[derive(Clone, Default)]
pub(super) struct Game {
    pub(super) lifetime: Arc<()>,
    #[cfg(windows)]
    pub(super) activity: vibeshine_sdk::application::windows::Activity,
    pub(super) desktop_uuid: String,
    pub(super) playback: crate::client::actions::Playback,
    pub(super) terminate_on_pause: bool,
    // A later request may activate a different client profile. It cannot
    // retroactively change the original desktop's resume contract.
    #[cfg(windows)]
    pub(super) match_display_on_resume: bool,
}

impl Sessions {
    /// A weak reference in a pending launch or an old hook is not a viewer.
    /// Only a connected and still-authorized channel can keep the desktop.
    /// Call with the primary slot locked, never with a guest slot locked.
    pub(super) fn viewing(&self, game: &Game) -> bool {
        let source = Arc::downgrade(&game.lifetime);
        self.additional().iter().any(|channel| {
            channel
                .lock()
                .as_ref()
                .and_then(|launch| launch.extension.as_ref())
                .is_some_and(|s| {
                    s.source.as_ref().is_some_and(|token| token.ptr_eq(&source)) && s.live()
                })
        })
    }

    // The primary mutex serializes reservations. Avoid touching the primary
    // mutex while holding the list or a secondary channel's mutex.
    pub(super) fn additional(&self) -> Vec<Arc<Channel>> {
        let mut channels = self.additional.lock().unwrap_or_else(|e| e.into_inner());
        channels.retain(|channel| channel.lock().is_some());
        channels.clone()
    }

    pub(super) fn input_entry(&self) -> Option<vibeshine_sdk::client::Entry> {
        self.additional().iter().find_map(|channel| {
            let slot = channel.lock();
            let launch = slot.as_ref()?;
            let session = launch.extension.as_ref()?;
            let app = launch.app.as_ref()?;
            (launch.active && session.input_only && session.remote.is_none() && session.live())
                .then(|| app.entry())
        })
    }

    /// A viewer joining Remote Input needs a live source just as a viewer
    /// joining Desktop does. Never let a chain of borrowers outlive its owner.
    pub(super) fn input_source(&self) -> Option<Weak<()>> {
        self.additional().iter().find_map(|channel| {
            let slot = channel.lock();
            let launch = slot.as_ref()?;
            let session = launch.extension.as_ref()?;
            (launch.active && session.input_only && session.remote.is_none() && session.live())
                .then(|| {
                    session
                        .source
                        .clone()
                        .unwrap_or_else(|| Arc::downgrade(&launch.game.lifetime))
                })
        })
    }

    pub(super) fn allocate_channel(
        &self,
        peer: IpAddr,
        owner: [u8; 32],
        extra: bool,
        role: Option<remote::Role>,
    ) -> Result<Arc<Channel>, Failure> {
        let channels = self.additional();
        let mut ordinary = 0;
        for channel in &channels {
            let slot = channel.lock();
            let Some(l) = slot.as_ref() else { continue };
            if !extra && l.cancelled.load(Ordering::Acquire) {
                // A confirmed replacement can already use the primary
                // sockets while its former viewer transport drains.
                continue;
            }
            let other = l.extension.as_ref().and_then(|s| s.remote);
            if l.owner == owner && role == Some(remote::Role::Input) && other == role {
                continue;
            }
            if !matches!(other, Some(remote::Role::Monitor(_))) {
                ordinary += 1;
            }
            if (l.owner == owner && role.is_none() && other.is_none())
                || l.pending() && l.peer == peer.to_canonical()
            {
                return Err(Failure::StreamCapacity(
                    "This device or its pending negotiation already has a channel",
                ));
            }
        }
        if !extra {
            return Ok(self.primary.clone());
        }
        // Bound provider and socket use even if admitted clients never PLAY.
        if channels.len()
            >= MAX_ADDITIONAL + usize::from(vibeshine_sdk::session::screens::MAX_SCREENS)
            || ordinary >= MAX_ADDITIONAL && !matches!(role, Some(remote::Role::Monitor(_)))
        {
            return Err(Failure::StreamCapacity(
                "All additional Moonlight channels are in use",
            ));
        }
        launch_requirement(
            &self.logger,
            "Independent Moonlight media ports",
            "The host could not reserve separate sockets for this client",
            || -> io::Result<_> {
                let ports = if matches!(role, Some(remote::Role::Monitor(_))) {
                    [0; 3]
                } else {
                    self.primary.ports
                };
                let sockets = Arc::new(additional_sockets(self.bind.ip(), ports, &self.logger)?);
                let ports = sockets.ports()?;
                Ok(Arc::new(Channel::new(sockets, ports, self.logger.clone())))
            },
        )
    }

    pub(super) fn publish_channel(&self, channel: Arc<Channel>, launch: Launch) {
        *channel.lock() = Some(launch);
        self.additional
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(channel);
    }
}

#[test]
fn additional_media_groups_skip_busy_ports_and_reuse_released_groups() {
    let ip = IpAddr::from([127, 0, 0, 1]);
    let logger = Logger::stderr("additional media");
    // Find four complete groups on loopback without relying on a fixed port.
    let base = (21000..31000)
        .step_by(12)
        .find(|base| {
            (0..12)
                .map(|offset| std::net::UdpSocket::bind((ip, base + offset)))
                .collect::<io::Result<Vec<_>>>()
                .is_ok()
        })
        .unwrap();
    let group = |n: u16| [base + n * 3 + 2, base + n * 3, base + n * 3 + 1];
    let primary = Sockets::bind(ip, group(0)).unwrap();
    let open = || additional_sockets(ip, primary.ports().unwrap(), &logger).unwrap();
    let first = open();
    let second = open();
    let third = open();
    assert_eq!(first.ports().unwrap(), group(1));
    assert_eq!(second.ports().unwrap(), group(2));
    assert_eq!(third.ports().unwrap(), group(3));
    drop(second);
    assert_eq!(open().ports().unwrap(), group(2));
}
