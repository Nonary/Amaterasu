//! Only the elevated console opens VHF. A limited worker sends fixed-size
//! controller reports, never a device ID, user, session or driver command.
use super::*;
use crate::{Snapshot, windows::vhf::managed};
use std::{
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::{Duration, Instant},
};
use vibeshine_sdk::logging::Logger;
use windows_sys::Win32::Foundation::CloseHandle;
const ACTIVE: usize = 0;
const SEQUENCE: usize = 1;
const STATUS: usize = 5;
const MOTORS: usize = 6;
const READY: u32 = 1;
const FAILED: u32 = 2;
const ERROR: &str = "The session's native VHF controller is unavailable";

pub(crate) fn enabled() -> bool {
    std::env::var_os("VIBESHINE_MANAGED_VHF").as_deref() == Some("1".as_ref())
}
fn mapping(pid: u32, session: u32) -> String {
    format!(r"Global\Amaterasu.ManagedPad.{pid}.{session}")
}

impl Page {
    fn open_broker(pid: u32, session: u32) -> Result<Self, Fault> {
        let name: Vec<_> = mapping(pid, session).encode_utf16().chain([0]).collect();
        // SAFETY: the managed worker already verified the controller PID
        // through its pipe. Only map one fixed-size page.
        unsafe {
            let access = FILE_MAP_READ | FILE_MAP_WRITE;
            let raw = OpenFileMappingW(access, 0, name.as_ptr());
            if raw.is_null() {
                return Err(ERROR.into());
            }
            let view = MapViewOfFile(raw, access, 0, 0, WORDS * 4);
            if view.Value.is_null() {
                CloseHandle(raw);
                return Err(ERROR.into());
            }
            Ok(Self {
                _handle: OwnedHandle::from_raw_handle(raw),
                base: view.Value as usize,
            })
        }
    }
    fn snapshot(&self) -> Option<Snapshot> {
        let seq = self.word(SEQUENCE).load(SeqCst);
        if seq % 2 != 0 {
            return None;
        }
        let [a, b, c] = [2, 3, 4].map(|i| self.word(i).load(SeqCst));
        (seq == self.word(SEQUENCE).load(SeqCst)).then_some(Snapshot {
            buttons: a & 0xf3ff,
            lt: (a >> 16) as u8,
            rt: (a >> 24) as u8,
            x: b as i16,
            y: (b >> 16) as i16,
            rx: c as i16,
            ry: (c >> 16) as i16,
        })
    }
}

pub(crate) struct Broker {
    page: Arc<Page>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Broker {
    /// `user` is the only account or logon SID admitted to the device.
    pub(crate) fn start(pid: u32, session: u32, user: String) -> Result<Self, Fault> {
        let name = mapping(pid, session);
        let page = Arc::new(Page::create(&name, std::slice::from_ref(&user), true)?);
        let stop = Arc::new(AtomicBool::new(false));
        let (data, exit) = (page.clone(), stop.clone());
        let worker = thread::Builder::new()
            .name("managed-vhf".into())
            .spawn(move || {
                let mut device = None;
                let mut previous = None;
                while !exit.load(SeqCst) {
                    let active = data.word(ACTIVE).load(SeqCst);
                    if active == 0 {
                        drop(device.take());
                        previous = None;
                        data.word(MOTORS).store(0, SeqCst);
                        data.word(STATUS).store(0, SeqCst);
                        thread::park_timeout(Duration::from_millis(10));
                        continue;
                    }
                    let mut tick = || -> Result<(), Fault> {
                        if device.is_none() {
                            device = Some(managed::Pad::open(session, &user)?);
                        }
                        let pad = device.as_ref().unwrap();
                        if let Some(state) = data.snapshot()
                            && previous != Some(state)
                            && !exit.load(SeqCst)
                            && data.word(ACTIVE).load(SeqCst) == active
                        {
                            pad.write(state)?;
                            previous = Some(state);
                        }
                        if let Some([low, high]) = pad.poll()? {
                            data.word(MOTORS)
                                .store(u32::from(low) | (u32::from(high) << 16), SeqCst);
                        }
                        data.word(STATUS).store(READY, SeqCst);
                        Ok(())
                    };
                    if let Err(fault) = tick() {
                        data.word(STATUS).store(FAILED, SeqCst);
                        drop(device.take());
                        previous = None;
                        let _ = Logger::stderr(crate::MODULE_ID).log_warning(
                            "Managed controller stopped",
                            fault.0,
                            "This game continues without a pad. No shared device is used",
                        );
                        while !exit.load(SeqCst) && data.word(ACTIVE).load(SeqCst) != 0 {
                            thread::park_timeout(Duration::from_millis(10));
                        }
                    }
                    thread::park_timeout(Duration::from_millis(3));
                }
                data.word(STATUS).store(FAILED, SeqCst);
            })
            .map_err(|_| ERROR)?;
        Ok(Self {
            page,
            stop,
            worker: Some(worker),
        })
    }
}
impl Drop for Broker {
    fn drop(&mut self) {
        self.stop.store(true, SeqCst);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let start = Instant::now();
            while !worker.is_finished() && start.elapsed() < Duration::from_millis(500) {
                thread::sleep(Duration::from_millis(2));
            }
            if !worker.is_finished() || worker.join().is_err() {
                let _ = Logger::stderr(crate::MODULE_ID).log_warning(
                    "Managed controller cleanup pending",
                    ERROR,
                    "The VHF slot stays reserved through teardown",
                );
            }
        }
    }
}
struct Client {
    page: Arc<Page>,
    _broker: Option<Broker>,
}
impl Client {
    fn attach(page: Arc<Page>, broker: Option<Broker>) -> Result<Self, Fault> {
        let start = Instant::now();
        while page.word(STATUS).load(SeqCst) != 0 {
            if start.elapsed() > Duration::from_secs(2) {
                return Err(ERROR.into());
            }
            thread::sleep(Duration::from_millis(5));
        }
        page.word(ACTIVE)
            .compare_exchange(0, 1, SeqCst, SeqCst)
            .map_err(|_| ERROR)?;
        let client = Self {
            page,
            _broker: broker,
        };
        loop {
            match client.page.word(STATUS).load(SeqCst) {
                READY => return Ok(client),
                0 if start.elapsed() < Duration::from_secs(5) => {
                    thread::sleep(Duration::from_millis(5))
                }
                _ => return Err(ERROR.into()),
            }
        }
    }
}
impl Channel for Client {
    fn publish(&self, report: &[u8; 12]) -> Result<(), Fault> {
        self.page.word(SEQUENCE).fetch_add(1, SeqCst);
        for (i, bytes) in report.as_chunks::<4>().0.iter().enumerate() {
            self.page
                .word(2 + i)
                .store(u32::from_le_bytes(*bytes), SeqCst);
        }
        self.page.word(SEQUENCE).fetch_add(1, SeqCst);
        Ok(())
    }
    fn motors(&self) -> Result<[u16; 2], Fault> {
        if self.page.word(STATUS).load(SeqCst) != READY {
            return Err(ERROR.into());
        }
        let m = self.page.word(MOTORS).load(SeqCst);
        Ok([m as u16, (m >> 16) as u16])
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.publish(&[0; 12]);
        self.page.word(ACTIVE).store(0, SeqCst);
    }
}

pub fn native_worker_pads(pid: u32, session: u32) -> PrivatePads {
    PrivatePads::new(move || {
        Ok(Box::new(Client::attach(
            Arc::new(Page::open_broker(pid, session)?),
            None,
        )?))
    })
}
pub(crate) fn console_pads() -> PrivatePads {
    PrivatePads::new(move || {
        let mut session = 0;
        let user = account(&std::env::var("USERNAME").map_err(|_| IDENTITY)?)?;
        // SAFETY: verify only the actual host identity and interactive session.
        if crate::seat_capability() != Some("console")
            || unsafe {
                ProcessIdToSessionId(std::process::id(), &mut session) == 0
                    || !crate::pacing::matches_player(GetCurrentProcess(), &user)
            }
        {
            return Err(IDENTITY.into());
        }
        let broker = Broker::start(std::process::id(), session, sid_text(&user)?)?;
        Ok(Box::new(Client::attach(broker.page.clone(), Some(broker))?))
    })
}

#[test]
fn worker_report_is_fixed_size_and_coherent() {
    let pid = std::process::id();
    let name = mapping(pid, 17);
    let user = sid_text(&account(&std::env::var("USERNAME").unwrap()).unwrap()).unwrap();
    let users = [user];
    let page = Page::create(&name, &users, true).unwrap();
    assert!(Page::create(&name, &users, true).is_err());
    assert!(Page::open_broker(pid, 18).is_err());
    let client = Client {
        page: Arc::new(Page::open_broker(pid, 17).unwrap()),
        _broker: None,
    };
    assert!(client.motors().is_err());
    page.word(STATUS).store(READY, SeqCst);
    page.word(MOTORS).store(0x4321_1234, SeqCst);
    assert_eq!(client.motors().unwrap(), [0x1234, 0x4321]);
    client
        .publish(&[255, 255, 7, 11, 0, 128, 255, 127, 0, 45, 0, 206])
        .unwrap();
    let v = page.snapshot().unwrap();
    assert_eq!((v.buttons, v.lt, v.rt), (0xf3ff, 7, 11));
    assert_eq!((v.x, v.y, v.rx, v.ry), (i16::MIN, i16::MAX, 11520, -12800));
    page.word(SEQUENCE).fetch_add(1, SeqCst);
    assert!(page.snapshot().is_none());
    page.word(SEQUENCE).fetch_add(1, SeqCst);
    drop(client);
    assert!(page.snapshot() == Some(Snapshot::default()));
}
