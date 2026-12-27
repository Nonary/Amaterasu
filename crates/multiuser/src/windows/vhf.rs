//! Bind only the Xbox device and collection under our open VHF interface.
//! The shared root, physical controllers and other driver slots are read-only.
pub(crate) mod managed;
mod visibility;
use super::*;
use crate::vhf::{Binding, serve};
use std::io;
use vibeshine_gamepad_reports::vhf::{self, Port, XBOX_SERIES};
use visibility::{Arrival, Observer};

const INTERFACE: GUID = GUID::from_u128(0x27debbf5_1d1e_4e9c_906d_d104b1418b2b);
const XUSB: GUID = GUID::from_u128(0xec87f1e3_c13b_4100_b5f7_8b84d54260cb);
const XBOX: &str = "HID\\VID_045E&PID_0B12&IG_00\\";

// Use a native HID controller for the console. With two XInput pads,
// Windows can return neutral input to one foreground game even when
// device permissions and the XInput indices are independent.
#[derive(Clone, Copy)]
enum Model {
    Xbox,
    DualShock,
}

impl Model {
    fn profile(self) -> u16 {
        match self {
            Self::Xbox => XBOX_SERIES,
            Self::DualShock => vhf::DUALSHOCK,
        }
    }
    fn parent(self) -> &'static str {
        match self {
            Self::Xbox => XBOX,
            Self::DualShock => r"VHF\HID_DEVICE_SYSTEM_VHF\",
        }
    }
    fn collection(self) -> &'static str {
        match self {
            Self::Xbox => XBOX,
            Self::DualShock => r"HID\HID_DEVICE_SYSTEM_VHF\",
        }
    }
}

pub(crate) fn managed_readiness() -> &'static str {
    if connect().is_ok_and(|(driver, _)| {
        driver.supports(vhf::DUALSHOCK)
            && driver.supports(XBOX_SERIES)
            && driver.feedback_supported()
            && driver.capacity >= 2
    }) {
        "VHF supports DualShock 4 on the console and Xbox Series on the isolated desktop"
    } else {
        "Managed VHF is unavailable. Check driver support for DualShock 4, Xbox Series and vibration"
    }
}

struct PortFile(Handle);

impl Port for PortFile {
    fn exchange(&self, function: u32, request: &[u8], reply: &mut [u8]) -> io::Result<usize> {
        let mut returned = 0;
        // SAFETY: v2 METHOD_BUFFERED, synchronous file, buffers live for the call.
        unsafe {
            if DeviceIoControl(
                self.0.0,
                (0x22 << 16) | (3 << 14) | (function << 2),
                request.as_ptr().cast(),
                request.len() as u32,
                if reply.is_empty() {
                    null_mut()
                } else {
                    reply.as_mut_ptr().cast()
                },
                reply.len() as u32,
                &mut returned,
                null_mut(),
            ) == 0
            {
                return Err(vhf::driver_error(GetLastError() as i32));
            }
        }
        Ok(returned as usize)
    }
}

fn connect() -> Result<(vhf::Driver, u32), Fault> {
    let driver = Driver::open_interface(
        &INTERFACE,
        SECURITY_SQOS_PRESENT | SECURITY_IMPERSONATION | SECURITY_CONTEXT_TRACKING,
    )?;
    if !name(driver.node)?.starts_with("ROOT\\VIBESHINEVIRTUALGAMEPAD\\") {
        return Err("The VHF interface is not owned by the Vibeshine gamepad driver".into());
    }
    let port = vhf::Driver::query(Box::new(PortFile(driver.file)))
        .map_err(|_| "The Vibeshine VHF driver did not answer the v2 query")?;
    Ok((port, driver.node))
}

/// A read-only check for the launcher. XInput assigns indices in the calling
/// process, so report a conflict without disabling or reassigning hardware.
pub fn vhf_readiness() -> &'static str {
    use windows_sys::Win32::UI::Input::XboxController::{
        XINPUT_CAPABILITIES, XInputGetCapabilities,
    };
    if !vhf_available() {
        return "The Vibeshine VHF driver is unavailable or lacks Xbox Series input and feedback";
    }
    if session().is_err() {
        return "VHF is available. Check slot 0 inside the interactive Windows desktop";
    }
    let mut caps = XINPUT_CAPABILITIES::default();
    // SAFETY: this only reads capabilities into a local output record.
    match unsafe { XInputGetCapabilities(0, 0, &mut caps) } {
        ERROR_DEVICE_NOT_CONNECTED => "VHF Xbox Series is available and XInput slot 0 is free",
        ERROR_SUCCESS => {
            "VHF is available but XInput slot 0 is occupied. Disconnect the other controller before starting a slot-0 game"
        }
        _ => "VHF is available but Windows could not check XInput slot 0",
    }
}

pub fn vhf_available() -> bool {
    connect().is_ok_and(|(driver, _)| driver.supports(XBOX_SERIES) && driver.feedback_supported())
}

fn session() -> Result<u32, Fault> {
    let mut id = 0;
    // SAFETY: query only the local host process. Service session zero is shared.
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut id) } == 0
        || matches!(id, 0 | u32::MAX)
    {
        return Err("VHF multiuser input requires an interactive Windows desktop".into());
    }
    Ok(id)
}

pub(crate) fn run(link: &Link, cancel: &Cancellation) -> Result<(), Fault> {
    let session = session()?;
    let (driver, root) = connect()?;
    serve(link, cancel, driver, |id| Seat::reserve(root, id, session))
}

fn wide(id: &str) -> Vec<u16> {
    id.encode_utf16().chain([0]).collect()
}

struct Seat {
    nodes: Devices,
    arrival: Option<Arrival>,
    observer: Observer,
}

impl Seat {
    fn reserve(root: u32, id: u8, session: u32) -> Result<Option<Self>, Fault> {
        let Some(nodes) = Devices::reserve(root, id, session)? else {
            return Ok(None);
        };
        let (arrival, observer) = Arrival::start(root, id, session)?;
        Ok(Some(Self {
            nodes,
            arrival: Some(arrival),
            observer,
        }))
    }
}

impl Binding for Seat {
    fn attach(&mut self) -> Result<bool, Fault> {
        if !self.nodes.attach()? {
            return Ok(false);
        }
        self.arrival.as_ref().unwrap().confirm()?;
        self.arrival = None;
        Ok(true)
    }

    fn verify(&self) -> Result<(), Fault> {
        self.nodes.verify()?;
        self.observer.respond();
        Ok(())
    }

    fn detached(&self) -> Result<(), Fault> {
        self.nodes.detached()
    }
}

// The driver serializes CREATE across hosts. Also keep the ID reserved during
// PnP removal, between DESTROY and restoring the two detached properties.
struct Devices {
    _reservation: Handle,
    root: u32,
    session: u32,
    suffix: String,
    model: Model,
    pad: Option<Node>,
    hid: Option<Node>,
    assigned_at: Option<Instant>,
}

impl Devices {
    fn reserve(root: u32, id: u8, session: u32) -> Result<Option<Self>, Fault> {
        let key = wide(&format!("Global\\Vibeshine.Multiuser.Vhf.{id}"));
        // SAFETY: a named event is only a lifetime token. Do not signal or
        // wait on an existing object. Handles are never inherited.
        let (handle, status) = unsafe {
            SetLastError(0);
            let h = CreateEventW(null(), 1, 0, key.as_ptr());
            (h, GetLastError())
        };
        if handle.is_null() {
            if status == ERROR_ACCESS_DENIED {
                return Ok(None);
            }
            return Err("Windows could not reserve a VHF controller ID".into());
        }
        let reservation = Handle(handle);
        if status == ERROR_ALREADY_EXISTS {
            return Ok(None);
        }
        let suffix = format!("&VIBESHINEGAMEPAD{id}");
        for node in children(root)? {
            if name(node)?.ends_with(&suffix) {
                return Ok(None);
            }
        }
        let seat = Self {
            _reservation: reservation,
            root,
            session,
            suffix,
            model: Model::Xbox,
            pad: None,
            hid: None,
            assigned_at: None,
        };
        Ok(Some(seat))
    }

    fn find(&self) -> Result<Option<u32>, Fault> {
        let mut found = None;
        for node in children(self.root)? {
            if name(node)?.ends_with(&self.suffix) && found.replace(node).is_some() {
                return Err("Multiple VHF devices claim this controller ID".into());
            }
        }
        Ok(found)
    }
}

struct Node {
    dev: u32,
    instance: String,
    assigned: bool,
}

impl Node {
    fn new(dev: u32, model: &str) -> Result<Self, Fault> {
        let instance = name(dev)?;
        if !instance.starts_with(model) || property(dev, &DEVPKEY_Device_SessionId)?.is_some() {
            return Err(
                "The VHF device has an unexpected model or an existing Windows session".into(),
            );
        }
        Ok(Self {
            dev,
            instance,
            assigned: false,
        })
    }

    fn check(&self, parent: u32) -> Result<(), Fault> {
        let mut actual = 0;
        // SAFETY: one initialized DWORD receives the parent devinst.
        if unsafe { CM_Get_Parent(&mut actual, self.dev, 0) } != CR_SUCCESS
            || actual != parent
            || name(self.dev)? != self.instance
        {
            return Err("The VHF device identity changed".into());
        }
        Ok(())
    }

    fn check_unpublished(&self) -> Result<(), Fault> {
        // An existing XInput process can cache access at publication.
        // Reject a late match even if setting the property would succeed.
        let mut size = 0;
        let id = wide(&self.instance);
        // SAFETY: exact terminated collection instance and local size output.
        if unsafe {
            CM_Get_Device_Interface_List_SizeW(
                &mut size,
                &XUSB,
                id.as_ptr(),
                CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
            )
        } != CR_SUCCESS
            || size > 1
        {
            return Err(
                "The VHF interface may have been published before session assignment".into(),
            );
        }
        Ok(())
    }

    fn assign(&mut self, session: u32, collection: bool) -> Result<bool, Fault> {
        if let Some(owner) = property(self.dev, &DEVPKEY_Device_SessionId)? {
            if self.assigned && owner == session {
                return Ok(false);
            }
            return Err("The VHF device already has a session assignment".into());
        }
        if collection {
            self.check_unpublished()?;
        }
        // SAFETY: the newly created, unassigned device was matched to this
        // open driver's slot. Only retry absence during initial PnP startup.
        if unsafe {
            CM_Set_DevNode_PropertyW(
                self.dev,
                &DEVPKEY_Device_SessionId,
                DEVPROP_TYPE_UINT32,
                session.to_le_bytes().as_ptr(),
                4,
                0,
            )
        } != CR_SUCCESS
        {
            return Err(
                "Windows refused the VHF session assignment. Run the seat host elevated".into(),
            );
        }
        self.assigned = true;
        Ok(true)
    }

    fn restore(&self, session: u32) -> Result<(), Fault> {
        let id = wide(&self.instance);
        let mut ghost = 0;
        // SAFETY: a terminated exact instance ID, never a wildcard or subtree.
        // Restore only our originally absent property after the device is gone.
        unsafe {
            match CM_Locate_DevNodeW(&mut ghost, id.as_ptr(), CM_LOCATE_DEVNODE_PHANTOM) {
                CR_NO_SUCH_DEVNODE => return Ok(()),
                CR_SUCCESS if name(ghost)? == self.instance => (),
                _ => return Err("The detached VHF instance could not be verified".into()),
            }
            let Some(owner) = property(ghost, &DEVPKEY_Device_SessionId)? else {
                return Ok(());
            };
            let mut live = 0;
            if !self.assigned
                || owner != session
                || CM_Locate_DevNodeW(&mut live, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL)
                    != CR_NO_SUCH_DEVNODE
            {
                return Err("The detached VHF assignment is no longer ours".into());
            }
            if CM_Set_DevNode_PropertyW(
                ghost,
                &DEVPKEY_Device_SessionId,
                DEVPROP_TYPE_EMPTY,
                null(),
                0,
                0,
            ) != CR_SUCCESS
                || property(ghost, &DEVPKEY_Device_SessionId)?.is_some()
            {
                return Err("Windows did not clear the detached VHF assignment".into());
            }
        }
        Ok(())
    }
}

impl Devices {
    fn attach(&mut self) -> Result<bool, Fault> {
        self.attach_for(false)
    }
    fn attach_for(&mut self, broker: bool) -> Result<bool, Fault> {
        // Tag the driver child as soon as it exists. Waiting for the HID
        // collection first can race a running game's device arrival callback.
        if self.pad.is_none() {
            let Some(dev) = self.find()? else {
                return Ok(false);
            };
            self.pad = Some(Node::new(dev, self.model.parent())?);
        }
        let pad = self.pad.as_mut().unwrap();
        pad.check(self.root)?;
        let new_pad = pad.assign(self.session, false)?;
        if self.hid.is_none() {
            let collection = children(pad.dev)?;
            if collection.is_empty() {
                return Ok(false);
            }
            let [dev] = collection[..] else {
                return Err("The VHF controller exposed an ambiguous HID collection".into());
            };
            self.hid = Some(Node::new(dev, self.model.collection())?);
        }
        let hid = self.hid.as_mut().unwrap();
        hid.check(pad.dev)?;
        // The managed broker sends no data to its discovery device and
        // recreates it with a preinstalled ACL. Only the original direct
        // path relies on a session tag preceding publication.
        let new_hid = hid.assign(self.session, !broker)?;
        if new_hid || new_pad {
            self.assigned_at = Some(Instant::now());
            return Ok(false);
        }
        // Do not enumerate the interface list while Windows is publishing
        // it. Any rewrite of a transiently missing tag restarts this interval.
        if self
            .assigned_at
            .is_none_or(|at| at.elapsed() < Duration::from_millis(150))
        {
            return Ok(false);
        }
        if broker {
            // HID interface lists are filtered by the *calling* desktop.
            // The elevated broker must check the collection's PnP status,
            // not require the other user's interface to be visible here.
            let (mut flags, mut problem) = (0, 0);
            // SAFETY: the exact, validated collection and two DWORD outputs.
            let status = unsafe { CM_Get_DevNode_Status(&mut flags, &mut problem, hid.dev, 0) };
            return Ok(status == CR_SUCCESS && flags & DN_STARTED != 0 && problem == 0);
        }
        match hid::paths(Some(&hid.instance))?.len() {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("The Xbox controller published multiple HID interfaces".into()),
        }
    }

    fn verify(&self) -> Result<(), Fault> {
        let pad = self.pad.as_ref().unwrap();
        let hid = self.hid.as_ref().unwrap();
        pad.check(self.root)?;
        hid.check(pad.dev)?;
        if property(pad.dev, &DEVPKEY_Device_SessionId)? != Some(self.session)
            || property(hid.dev, &DEVPKEY_Device_SessionId)? != Some(self.session)
        {
            return Err("The VHF controller lost its Windows session assignment".into());
        }
        Ok(())
    }

    fn detached(&self) -> Result<(), Fault> {
        let start = Instant::now();
        while self.find()?.is_some() {
            if start.elapsed() >= Duration::from_secs(2) {
                return Err("Windows still reports the retiring VHF controller".into());
            }
            thread::sleep(Duration::from_millis(10));
        }
        let restore = |node: &Node| node.restore(self.session);
        let child = self.hid.as_ref().map_or(Ok(()), restore);
        child.and(self.pad.as_ref().map_or(Ok(()), restore))
    }
}

/// Qualify just the Windows arrival/teardown boundary even when an embedded
/// controller occupies a slot. This fixture never submits input or feedback.
#[test]
#[ignore = "run elevated on an idle Windows desktop with the VHF driver"]
fn neutral_device_lifecycle() {
    use vibeshine_sdk::lifecycle::ResourceReuse;
    let session = session().unwrap();
    for _ in 0..3 {
        let (driver, root) = connect().unwrap();
        assert!(children(root).unwrap().is_empty());
        let id = driver.capacity - 1;
        let mut devices = Devices::reserve(root, id, session).unwrap().unwrap();
        let claim = ResourceReuse::AfterRelease(format!("Vibeshine VHF controller {id}"))
            .claim(&Logger::stderr(crate::MODULE_ID))
            .unwrap();
        driver.create(id, XBOX_SERIES).unwrap();
        let start = Instant::now();
        let result = loop {
            match devices.attach() {
                Ok(true) => break devices.verify(),
                Ok(false) if start.elapsed() < Duration::from_secs(5) => {
                    if start.elapsed() < Duration::from_millis(25) {
                        thread::yield_now();
                    } else {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                Ok(false) => break Err("Timed out waiting for VHF assignment".into()),
                Err(e) => break Err(e),
            }
        };
        let destroyed = driver.destroy(id);
        drop(driver);
        devices.detached().unwrap();
        destroyed.unwrap();
        claim.confirm_release();
        result.unwrap();
    }
}
