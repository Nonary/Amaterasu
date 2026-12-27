//! A neutral controller lives with the authorized application, including pause.
//! A desktop with no application acquires its pad on the first input report.
use super::*;
use std::{sync::Weak, thread, time::Duration};

pub(super) trait Channel: Send + Sync {
    fn publish(&self, report: &[u8; 12]) -> Result<(), Fault>;
    fn motors(&self) -> Result<[u16; 2], Fault>;
    fn reset(&self) -> Result<(), Fault> {
        self.publish(&[0; 12])
    }
}

struct Binding {
    device: Box<dyn Channel>,
    busy: AtomicBool,
}

type Open = dyn Fn() -> Result<Box<dyn Channel>, Fault> + Send + Sync;
type Reservation = Option<(u64, Weak<Binding>)>;

#[derive(Clone)]
pub struct PrivatePads {
    open: Arc<Open>,
    // Only this instance's application or active controller holds a strong
    // reference. Another PLAY cannot adopt a retiring stream's handle.
    current: Arc<Mutex<Reservation>>,
}

pub struct Prepare(PrivatePads);

impl PrivatePads {
    pub(super) fn new(
        open: impl Fn() -> Result<Box<dyn Channel>, Fault> + Send + Sync + 'static,
    ) -> Self {
        Self {
            open: Arc::new(open),
            current: Default::default(),
        }
    }
    pub fn preparation(&self) -> Prepare {
        Prepare(self.clone())
    }

    fn acquire(&self, id: u64) -> Result<Arc<Binding>, Fault> {
        let mut current = self
            .current
            .lock()
            .map_err(|_| "The private controller reservation failed")?;
        if let Some((owner, weak)) = current.as_ref()
            && let Some(binding) = weak.upgrade()
        {
            return if id == *owner {
                Ok(binding)
            } else {
                Err("Another application still owns this private controller".into())
            };
        }
        let binding = Arc::new(Binding {
            device: (self.open)()?,
            busy: AtomicBool::new(false),
        });
        *current = Some((id, Arc::downgrade(&binding)));
        Ok(binding)
    }
}

// The native application factory and replacement gamepad factory have
// separate registrations so input cannot run before live grant checks.
impl StreamHooks for Prepare {
    fn application(&self, info: &StreamInfo, ctx: &ProviderContext) {
        if !info.controller || ctx.cancellation().is_cancelled() {
            return;
        }
        match self.0.acquire(info.session_id) {
            Ok(binding) => ctx.defer_cleanup(move || {
                drop(binding);
                Ok(())
            }),
            Err(fault) => {
                let _ = degraded(
                    ctx.logger(),
                    fault,
                    "The game starts without a private pad. Its first controller report can retry",
                );
            }
        }
    }
}

impl StreamHooks for PrivatePads {
    fn input(
        &self,
        info: &StreamInfo,
        ctx: &ProviderContext,
        input: &mut InputHooks,
        feedback: &mut FeedbackHooks,
    ) {
        let pads = self.clone();
        let id = info.session_id;
        let allowed = info.controller;
        let plugin = Multiuser(
            Mode::Private,
            Arc::new(move |link, cancel| {
                if !allowed {
                    return Err("Controller input is disabled for this stream".into());
                }
                let pad = pads.acquire(id)?;
                if pad.busy.swap(true, Ordering::AcqRel) {
                    return Err("The previous private controller is still active".into());
                }
                let _guard = Active(&pad, &link.logger);
                pump(&*pad.device, link, cancel)
            }),
        );
        plugin.input(info, ctx, input, feedback)
    }
}

struct Active<'a>(&'a Binding, &'a Logger);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        if let Err(fault) = self.0.device.reset() {
            let _ = degraded(
                self.1,
                fault,
                "Windows could not reset the departing controller. The other seat continues",
            );
        }
        self.0.busy.store(false, Ordering::Release);
    }
}

fn report(state: Snapshot) -> [u8; 12] {
    let mut bytes = [0; 12];
    bytes[..2].copy_from_slice(&((state.buttons & 0xf3ff) as u16).to_le_bytes());
    bytes[2] = state.lt;
    bytes[3] = state.rt;
    for (dest, value) in bytes[4..]
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip([state.x, state.y, state.rx, state.ry])
    {
        dest.copy_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn pump(device: &dyn Channel, link: &Link, cancel: &Cancellation) -> Result<(), Fault> {
    let mut last = None;
    let mut motors = [0; 2];
    while !link.stopped(cancel) {
        let snapshot = {
            let mut state = link.state.lock().unwrap();
            state.wake = Some(thread::current());
            state.snapshot
        };
        let bytes = report(snapshot);
        if last != Some(bytes) && !link.stopped(cancel) {
            device.publish(&bytes)?;
            last = Some(bytes);
        }
        let next = device.motors()?;
        {
            let mut state = link.state.lock().unwrap();
            state.phase = Phase::Live;
            if state.caps.rumble && next != motors {
                motors = next;
                state.feedback.clear();
                state.feedback.push(GamepadEffect::Rumble {
                    low: next[0],
                    high: next[1],
                });
            }
        }
        thread::park_timeout(Duration::from_millis(4));
    }
    Ok(())
}
