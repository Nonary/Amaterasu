//! The RDS stack, not a stream, creates and destroys the WTS monitor.
use super::super::{
    Ownership, RemoteLayout,
    remote::{Control, State},
};
use super::{
    Backend, Failure, Mode, Published, Stop, check, current_seat,
    driver::Driver,
    topology::{Binding, Topology},
};
use std::{
    cell::Cell,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};
use vibeshine_sdk::logging::Logger;

pub mod kmt;

/// The diagnostic may only prepare this exact WTS source and starting state.
#[derive(PartialEq)]
pub struct RemoteSnapshot(u32, String, State, Published, Binding, bool);

impl RemoteSnapshot {
    pub fn prepare_hdr(
        &self,
        mode: Mode,
        logger: Logger,
    ) -> Result<super::super::Session, Failure> {
        let seat = self.0;
        let instance = self.1.clone();
        let state = self.2;
        let binding = self.4;
        super::super::prepare_with(
            super::super::Request {
                mode,
                selection: super::super::Selection::Create,
                hdr: true,
            },
            logger,
            || false,
            move |_| {
                let remote = Remote::open(seat, RemoteLayout::default(), true)?;
                let (actual, _, path) = remote.snapshot()?;
                if remote.instance != instance || actual != state || path != binding {
                    return Err(Failure::Source);
                }
                Ok(remote)
            },
            super::super::super::TOPOLOGY_RESOURCE,
            None,
        )
        .result
    }
}
pub fn remote_snapshot() -> Result<RemoteSnapshot, Failure> {
    let seat = current_seat()?.ok_or(Failure::Session)?;
    let remote = Remote::open(seat, RemoteLayout::default(), false)?;
    let (state, output, binding) = remote.snapshot()?;
    Ok(RemoteSnapshot(
        seat,
        remote.instance,
        state,
        output,
        binding,
        binding.active_hdr(),
    ))
}

fn binding_bytes(seat: u32, state: State, b: Binding) -> [u8; 44] {
    let mut result = [0; 44];
    for (out, value) in result.as_chunks_mut::<4>().0.iter_mut().zip([
        seat,
        b.source.LowPart,
        b.source.HighPart as u32,
        b.source_id,
        b.adapter.LowPart,
        b.adapter.HighPart as u32,
        b.id,
        b.rotation,
        state.panel.id as u32,
        (state.panel.id >> 32) as u32,
        state.panel.serial,
    ]) {
        out.copy_from_slice(&value.to_le_bytes());
    }
    result
}

fn activate_source(seat: u32, state: State, b: Binding, stop: &Stop) -> Result<(), String> {
    use std::{
        io::Write,
        os::windows::process::CommandExt,
        process::{Command, Stdio},
    };
    let exe = std::env::current_exe()
        .map_err(|_| "Host location unknown")?
        .with_file_name("amaterasu-remote-hdr.exe");
    let mut child = Command::new(exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|_| "The seat HDR helper could not start")?;
    let until = Instant::now() + Duration::from_millis(2100);
    if child
        .stdin
        .take()
        .is_some_and(|mut pipe| pipe.write_all(&binding_bytes(seat, state, b)).is_ok())
    {
        loop {
            if stop.check().is_err() || Instant::now() >= until {
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) => {
                    return Err("The remote FP16 source could not be activated and verified".into());
                }
                Err(_) => break,
                Ok(None) => thread::sleep(Duration::from_millis(20)),
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Err("Remote HDR activation was cancelled or exceeded its deadline".into())
}

pub(in super::super) struct Remote {
    driver: Driver,
    seat: u32,
    instance: String,
    layout: RemoteLayout,
    hdr: bool,
}

#[derive(Clone)]
pub(in super::super) struct Reservation {
    original: State,
    binding: Binding,
    applied: Rc<Cell<State>>,
    held: Rc<Cell<bool>>,
}

impl Remote {
    pub(in super::super) fn open(
        seat: u32,
        layout: RemoteLayout,
        hdr: bool,
    ) -> Result<Self, Failure> {
        let driver = Driver::remote(seat)?;
        let instance = driver.instance()?;
        Ok(Self {
            driver,
            seat,
            instance,
            layout,
            hdr,
        })
    }

    pub(super) fn inspect(seat: u32) -> Result<(), Failure> {
        let remote = Self::open(seat, RemoteLayout::default(), false)?;
        remote.snapshot().map(|_| ())
    }

    fn snapshot(&self) -> Result<(State, Published, Binding), Failure> {
        if current_seat()? != Some(self.seat) || self.driver.instance()? != self.instance {
            return Err(Failure::Session);
        }
        let state = self.driver.read()?;
        let (output, binding) = Topology::active()?.remote(&self.instance, state.panel.product)?;
        if binding.rotation != state.settings.turns + 1
            || output.desktop.mode.width != state.settings.desktop().width
            || output.desktop.mode.height != state.settings.desktop().height
        {
            return Err(Failure::Mode);
        }
        Ok((state, output, binding))
    }

    fn verified(&self, lease: &Reservation) -> Result<Published, Failure> {
        let (actual, output, binding) = self.snapshot()?;
        if !lease.held.get() || actual != lease.applied.get() || !binding.same_path(lease.binding) {
            return Err(Failure::Lease);
        }
        Ok(output)
    }
}

impl Backend for Remote {
    type Lease = Reservation;
    fn ownership(&self) -> Ownership {
        Ownership::Remote
    }

    fn borrow(&self, interface: &str) -> Result<Published, Failure> {
        let (_, output, _) = self.snapshot()?;
        if !output.monitor_interface.eq_ignore_ascii_case(interface) {
            return Err(Failure::Source);
        }
        Ok(output)
    }

    fn allocate(&self) -> Result<Reservation, Failure> {
        let (original, _, binding) = self.snapshot()?;
        self.driver.reserve(original.panel)?;
        Ok(Reservation {
            original,
            binding,
            applied: Rc::new(Cell::new(original)),
            held: Rc::new(Cell::new(true)),
        })
    }

    fn create(&self, lease: &Reservation, mode: Mode, stop: &Stop) -> Result<Published, Failure> {
        let mut next = lease.original;
        next.settings = next.settings.requested(mode, self.layout)?;
        self.verified(lease)?;
        check(stop)?;
        if next != lease.original {
            self.driver.mode(next.panel, next.settings)?;
            lease.applied.set(next);
        }
        if !self.layout.preserve_hdr && !self.hdr && next.settings.hdr {
            check(stop)?;
            next.settings.hdr = false;
            self.driver.color(next.panel, next.settings)?;
            lease.applied.set(next);
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            check(stop)?;
            match self.verified(lease) {
                Ok(output)
                    if super::super::refresh_matches(
                        output.desktop.mode.refresh_millihz,
                        mode.refresh_millihz,
                    ) || Instant::now() >= deadline =>
                {
                    return Ok(output);
                }
                Err(error) if Instant::now() >= deadline => return Err(error),
                _ => thread::sleep(Duration::from_millis(40)),
            }
        }
    }

    fn confirm(&self, lease: &Reservation, output: &Published) -> Result<(), Failure> {
        if self.verified(lease)? != *output {
            return Err(Failure::Source);
        }
        Ok(())
    }
    fn isolate(
        &self,
        lease: &Reservation,
        output: &mut Published,
        stop: &Stop,
    ) -> Result<bool, Failure> {
        check(stop)?;
        self.confirm(lease, output)?;
        Ok(true) // Already the only WTS path. Never run console SetDisplayConfig.
    }

    fn enable_hdr(
        &self,
        lease: &Reservation,
        output: &Published,
        _logger: &Logger,
        stop: &Stop,
    ) -> Result<(), String> {
        self.confirm(lease, output).map_err(|e| e.to_string())?;
        let mut state = lease.applied.get();
        if !state.panel.hdr_supported {
            return Err("The session driver did not advertise HDR".into());
        }
        if !state.settings.hdr {
            check(stop).map_err(|e| e.to_string())?;
            state.settings.hdr = true;
            self.driver
                .color(state.panel, state.settings)
                .map_err(|e| e.to_string())?;
            lease.applied.set(state);
        }
        let start = Instant::now();
        let mut attempted = false;
        loop {
            check(stop).map_err(|e| e.to_string())?;
            if self.confirm(lease, output).is_ok() && lease.binding.active_hdr() {
                return Ok(());
            }
            if !attempted
                && start.elapsed() >= Duration::from_millis(200)
                && let Ok((current, _, binding)) = self.snapshot()
                && current == state
                && binding.same_path(lease.binding)
                && crate::windows::native::remote_color(binding.adapter, binding.id)
                    == Some((true, false))
            {
                attempted = true;
                activate_source(self.seat, state, binding, stop)?;
                continue;
            }
            if start.elapsed() >= Duration::from_millis(1000) {
                return Err(
                    "Windows has not activated a 10-bit HDR source on the remote monitor".into(),
                );
            }
            thread::sleep(Duration::from_millis(40));
        }
    }

    fn release(&self, lease: &Reservation) -> Result<(), Failure> {
        if !lease.held.get() {
            return Ok(());
        }
        self.driver.restore().map_err(|_| Failure::Release)?;
        lease.held.set(false);
        Ok(())
    }
}
