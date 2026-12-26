//! A startup slot belongs to one PLAY registry. The host-wide provider
//! never retains an open session or an idle worker shared between streams.
use super::*;
use std::sync::{Arc, Mutex};
use vibeshine::plugin_cleanup::CLEANUP_GRACE;

impl SignedEncoderProvider {
    /// Allocate a fresh startup handoff for one playback registry. Only the
    /// exact successful probe can transfer this worker to an active session.
    /// Reopens and fallback candidates retain ordinary independent launches.
    pub fn playback_attempt(self: &Arc<Self>) -> Arc<dyn EncoderProvider> {
        Arc::new(Attempt {
            provider: self.clone(),
            stage: Arc::new(Mutex::new(Stage::New)),
        })
    }
}

struct Attempt {
    provider: Arc<SignedEncoderProvider>,
    stage: Arc<Mutex<Stage>>,
}

enum Stage {
    New,
    Enumerated(Box<Connection>),
    Probing,
    Ready(Box<Connection>, String, Box<EncoderConfig>),
    Closed,
}

impl Attempt {
    fn provider(&self) -> EncoderResult<&SignedEncoderProvider> {
        if !self.provider.playback {
            let reason = "Playback requires a provider bound to the live encoder role";
            warn(&self.provider.logger, "encoder.startup", reason);
            return Err(EncoderError::new(EncoderErrorKind::Unavailable, reason));
        }
        Ok(&self.provider)
    }

    // No child I/O or retirement under the lock. Abandon an unused worker
    // even while a different provider remains selected for the full stream.
    fn stage(&self, connection: Connection) {
        let mut slot = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(*slot, Stage::New) {
            return;
        }
        let pending = Arc::downgrade(&self.stage);
        if std::thread::Builder::new()
            .name("encoder-startup-expiry".into())
            .spawn(move || {
                std::thread::sleep(CONTROL_TIMEOUT);
                if let Some(pending) = pending.upgrade() {
                    let expired = std::mem::replace(
                        &mut *pending.lock().unwrap_or_else(|e| e.into_inner()),
                        Stage::Closed,
                    );
                    drop(expired);
                }
            })
            .is_err()
        {
            *slot = Stage::Closed;
            drop(slot);
            let _ = self.provider.logger.log_warning(
                "Encoder startup reuse is unavailable",
                "The host could not bound the lifetime of an unused worker",
                "Probe and open will start independent workers.",
            );
            return;
        }
        *slot = Stage::Enumerated(Box::new(connection));
    }

    fn revalidate(&self, connection: &Connection) -> EncoderResult<()> {
        if !connection
            .worker
            .activation()
            .is_some_and(|grant| grant.refresh())
            || !matches!(
                self.provider
                    .module
                    .prepare_launch(None, &self.provider.logger),
                Ok(Some(_))
            )
        {
            let reason = "The staged encoder no longer has current approval or its required driver";
            warn(&self.provider.logger, "encoder.startup", reason);
            return Err(EncoderError::new(EncoderErrorKind::Interrupted, reason));
        }
        Ok(())
    }
}

impl EncoderProvider for Attempt {
    fn enumerate(&self) -> EncoderResult<Vec<EncoderCandidate>> {
        // A rediscovery invalidates an earlier, unconsumed inventory. Close
        // that process before retrying an exclusive worker.
        let unused = {
            let mut slot = self.stage.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*slot, Stage::Enumerated(_) | Stage::Ready(..)) {
                std::mem::replace(&mut *slot, Stage::Closed)
            } else {
                Stage::Closed
            }
        };
        drop(unused);
        let mut connection = self.provider()?.launch()?;
        let candidates = connection.enumerate()?;
        if connection.handoff && !candidates.is_empty() {
            self.stage(connection);
        }
        Ok(candidates)
    }

    fn probe(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<()> {
        let staged = {
            let mut slot = self.stage.lock().unwrap_or_else(|e| e.into_inner());
            let next = if matches!(*slot, Stage::Enumerated(_)) {
                Stage::Probing
            } else {
                Stage::Closed
            };
            std::mem::replace(&mut *slot, next)
        };
        let Stage::Enumerated(mut connection) = staged else {
            drop(staged);
            return self.provider()?.probe(candidate, config, context);
        };
        self.revalidate(&connection)?;
        connection.probe(candidate, config)?;
        // A cleanup timeout must not invalidate a successful probe. No open
        // has been dispatched yet, so a fresh worker remains a safe fallback.
        let deadline = Instant::now() + CLEANUP_GRACE;
        if let Err(error) = connection
            .try_exchange(
                "encoder.handoff",
                Duration::from_millis(150),
                |client, stream, _| client.handoff(stream),
            )
            .and_then(|result| result)
        {
            let _ = connection.control.socket.shutdown(std::net::Shutdown::Both);
            connection.client.shutdown();
            connection.worker.retire_by(false, deadline);
            let _ = self.provider.logger.log_warning(
                "Could not confirm encoder probe cleanup",
                error.reason(),
                "The probe succeeded. Open will use an independently authorized worker.",
            );
            return Ok(());
        }
        let mut slot = self.stage.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(*slot, Stage::Probing) {
            *slot = Stage::Ready(connection, candidate.into(), Box::new(config.clone()));
        }
        Ok(())
    }

    fn open(
        &self,
        candidate: &str,
        config: &EncoderConfig,
        context: &ProviderContext,
    ) -> EncoderResult<Box<dyn EncoderSession>> {
        let staged = std::mem::replace(
            &mut *self.stage.lock().unwrap_or_else(|e| e.into_inner()),
            Stage::Closed,
        );
        match staged {
            Stage::Ready(connection, name, expected)
                if name == candidate && *expected == *config =>
            {
                self.revalidate(&connection)?;
                connection.open(candidate, config)
            }
            unused => {
                drop(unused);
                self.provider()?.open(candidate, config, context)
            }
        }
    }
}
