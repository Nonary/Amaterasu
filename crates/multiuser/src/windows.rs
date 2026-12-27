//! Only the helper thread owns the driver handle, connection and PnP nodes.
//! Assign a session only to the two device nodes created for a controller.
#![allow(unsafe_code)]

mod private;
mod session_pad;
pub use session_pad::native::native_worker_pads;
pub use session_pad::session_pads;
pub(crate) use session_pad::session_pads_for;
pub(crate) use session_pad::{native, sid_text};
pub(crate) use vhf::managed::ConsolePad;
pub(crate) use vhf::managed_readiness;
mod vhf;
pub(crate) use private::{account, pads_for};
pub use private::{private_pads, private_readiness};

/// A profile host runs in the same interactive session as the desktop.
/// A second listener in that session must never advertise isolation.
pub fn profile_capability() -> Option<&'static str> {
    seat_capability().filter(|role| *role == "console")
}

pub(super) use vhf::run as run_vhf;
pub use vhf::{vhf_available, vhf_readiness};

use super::{
    Fault, Link, Mode, hid,
    usbip::{self, Identity, Import},
    vhci,
};
use std::{
    fs::OpenOptions,
    os::windows::fs::OpenOptionsExt,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use vibeshine_sdk::{
    lifecycle::Cancellation,
    logging::Logger,
    network::{NetworkError, NetworkResult, Purpose, TcpServer},
};
use windows_sys::{
    Win32::{
        Devices::{DeviceAndDriverInstallation::*, Properties::*},
        Foundation::*,
        Storage::FileSystem::*,
        System::{
            Com::CoCreateGuid, IO::*, RemoteDesktop::ProcessIdToSessionId, Threading::CreateEventW,
        },
    },
    core::GUID,
};

/// Match the display and audio adapters. Never export a Windows session ID.
/// Check again at launch in case the console assignment has changed.
pub fn seat_capability() -> Option<&'static str> {
    use windows_sys::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
    let mut id = 0;
    // SAFETY: The first call writes one DWORD for this process. Neither call
    // acquires a session handle.
    let (ok, console) = unsafe {
        (
            ProcessIdToSessionId(std::process::id(), &mut id),
            WTSGetActiveConsoleSessionId(),
        )
    };
    if ok == 0 || matches!(id, 0 | u32::MAX) || matches!(console, 0 | u32::MAX) {
        return None;
    }
    if id == console {
        Some("console")
    } else {
        // A disconnected RDP desktop is not a viable isolated seat.
        super::pacing::connected(id).then_some("isolated")
    }
}

const INTERFACE: GUID = GUID::from_u128(0xb4030c06_dc5f_4fcc_87eb_e5515a0935c0);

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: each non-null, valid handle has one owner.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

struct Driver {
    file: Handle,
    node: u32,
}

/// Probe the same USB/IP controller interface used on attachment. Do
/// not create a controller, change a PnP property or publish its inventory.
pub fn controller_inventory_available() -> bool {
    Driver::open().and_then(|driver| driver.inventory()).is_ok()
}

impl Driver {
    fn open() -> Result<Self, Fault> {
        Self::open_interface(&INTERFACE, FILE_FLAG_OVERLAPPED)
            .map_err(|_| "The host cannot open the installed USB/IP driver".into())
    }

    fn open_interface(interface: &GUID, options: u32) -> Result<Self, Fault> {
        let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
        let mut size = 0;
        // SAFETY: CM reports counts in UTF-16 units. A capped, zeroed list
        // and a terminated interface path stay alive until CreateFile returns.
        unsafe {
            if CM_Get_Device_Interface_List_SizeW(&mut size, interface, null(), flags) != CR_SUCCESS
                || !(2..=65536).contains(&size)
            {
                return Err("The virtual controller interface is unavailable".into());
            }
            let mut paths = vec![0u16; size as usize];
            if CM_Get_Device_Interface_ListW(interface, null(), paths.as_mut_ptr(), size, flags)
                != CR_SUCCESS
            {
                return Err("The controller interface list changed".into());
            }
            for path in paths.split_inclusive(|c| *c == 0) {
                if path.len() < 2 || path.last() != Some(&0) {
                    break;
                }
                let mut instance = [0u16; 201];
                let mut bytes = 400;
                let mut kind = 0;
                let mut node = 0;
                if CM_Get_Device_Interface_PropertyW(
                    path.as_ptr(),
                    &DEVPKEY_Device_InstanceId,
                    &mut kind,
                    instance.as_mut_ptr().cast(),
                    &mut bytes,
                    0,
                ) != CR_SUCCESS
                    || kind != DEVPROP_TYPE_STRING
                    || CM_Locate_DevNodeW(&mut node, instance.as_ptr(), 0) != CR_SUCCESS
                {
                    continue;
                }
                let handle = CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL | options,
                    null_mut(),
                );
                if handle != INVALID_HANDLE_VALUE {
                    return Ok(Self {
                        file: Handle(handle),
                        node,
                    });
                }
            }
        }
        Err("The host cannot open the controller interface".into())
    }

    fn inventory(&self) -> Result<Vec<u8>, Fault> {
        let data = Request::begin(
            self,
            vhci::QUERY,
            vhci::QUERY_SIZE.to_le_bytes().to_vec(),
            vhci::INVENTORY,
        )?
        .wait()?;
        if vhci::devices(&data).is_none() {
            return Err("The USB/IP inventory reply is incompatible".into());
        }
        Ok(data)
    }
}

// The call can outlive cancellation. Keep every buffer and the OVERLAPPED
// address stable through completion, including an early return from serve().
struct Request<'a> {
    driver: &'a Driver,
    _event: Handle,
    overlap: Box<OVERLAPPED>,
    _input: Vec<u8>,
    output: Vec<u8>,
    pending: bool,
}

impl<'a> Request<'a> {
    fn begin(
        driver: &'a Driver,
        function: u32,
        input: Vec<u8>,
        capacity: usize,
    ) -> Result<Self, Fault> {
        // SAFETY: the OS receives an initialized, private, manual-reset event.
        let event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if event.is_null() {
            return Err("Windows could not create the USB/IP completion event".into());
        }
        let mut overlap = Box::<OVERLAPPED>::default();
        overlap.hEvent = event;
        let mut request = Self {
            driver,
            _event: Handle(event),
            overlap,
            _input: input,
            output: vec![0; capacity],
            pending: false,
        };
        let code = (0x22 << 16) | (3 << 14) | (function << 2);
        // SAFETY: buffers are owned by the request and Drop drains pending I/O.
        unsafe {
            if DeviceIoControl(
                driver.file.0,
                code,
                request._input.as_ptr().cast(),
                request._input.len() as u32,
                request.output.as_mut_ptr().cast(),
                capacity as u32,
                null_mut(),
                &mut *request.overlap,
            ) == 0
                && GetLastError() != ERROR_IO_PENDING
            {
                return Err("usbip-win2 rejected the driver request".into());
            }
        }
        request.pending = true;
        Ok(request)
    }

    fn complete(&mut self, timeout: u32) -> Result<bool, Fault> {
        if !self.pending {
            return Ok(true);
        }
        let mut count = 0;
        // SAFETY: only this helper completes the request.
        unsafe {
            if GetOverlappedResultEx(self.driver.file.0, &*self.overlap, &mut count, timeout, 0)
                == 0
            {
                if matches!(GetLastError(), WAIT_TIMEOUT | ERROR_IO_INCOMPLETE) {
                    return Ok(false);
                }
                return Err("The USB/IP driver operation did not complete".into());
            }
        }
        self.pending = false;
        if count as usize > self.output.len() {
            return Err("The USB/IP driver reply was oversized".into());
        }
        self.output.truncate(count as usize);
        Ok(true)
    }

    fn wait(mut self) -> Result<Vec<u8>, Fault> {
        if !self.complete(1000)? {
            return Err("The USB/IP driver did not respond within one second".into());
        }
        Ok(std::mem::take(&mut self.output))
    }
}

impl Drop for Request<'_> {
    fn drop(&mut self) {
        if self.pending {
            // SAFETY: cancellation is asynchronous. Only the SDK helper can
            // wait here. The host bounds retirement independently.
            unsafe {
                let mut count = 0;
                CancelIoEx(self.driver.file.0, &*self.overlap);
                GetOverlappedResult(self.driver.file.0, &*self.overlap, &mut count, 1);
            }
        }
    }
}

fn children(parent: u32) -> Result<Vec<u32>, Fault> {
    let mut nodes = Vec::new();
    let mut node = 0;
    // SAFETY: CM writes one device instance per successful call.
    let mut status = unsafe { CM_Get_Child(&mut node, parent, 0) };
    while status == CR_SUCCESS && nodes.len() < 256 {
        nodes.push(node);
        status = unsafe { CM_Get_Sibling(&mut node, node, 0) };
    }
    if status != CR_NO_SUCH_DEVNODE {
        return Err("The controller device tree could not be verified".into());
    }
    Ok(nodes)
}

fn name(node: u32) -> Result<String, Fault> {
    let mut buffer = [0u16; 201];
    // SAFETY: leave a trailing NUL in the local array.
    if unsafe { CM_Get_Device_IDW(node, buffer.as_mut_ptr(), 200, 0) } != CR_SUCCESS {
        return Err("The controller device disappeared during verification".into());
    }
    let end = buffer.iter().position(|c| *c == 0).unwrap();
    Ok(String::from_utf16_lossy(&buffer[..end]).to_ascii_uppercase())
}

fn property(node: u32, key: &DEVPROPKEY) -> Result<Option<u32>, Fault> {
    let mut value = [0u8; 4];
    let mut size = 4;
    let mut kind = 0;
    // SAFETY: only accept a complete, typed DWORD.
    match unsafe {
        CM_Get_DevNode_PropertyW(node, key, &mut kind, value.as_mut_ptr(), &mut size, 0)
    } {
        CR_SUCCESS if size == 4 && kind == DEVPROP_TYPE_UINT32 => {
            Ok(Some(u32::from_le_bytes(value)))
        }
        CR_NO_SUCH_VALUE => Ok(None),
        _ => Err("Windows could not verify a device property".into()),
    }
}

fn bind_node(node: u32, session: u32) -> Result<(), Fault> {
    if property(node, &DEVPKEY_Device_SessionId)?.is_none() {
        // SAFETY: only the matched local import is eligible. Never overwrite
        // a different session or change the shared controller or hub.
        if unsafe {
            CM_Set_DevNode_PropertyW(
                node,
                &DEVPKEY_Device_SessionId,
                DEVPROP_TYPE_UINT32,
                session.to_le_bytes().as_ptr(),
                4,
                0,
            )
        } != CR_SUCCESS
        {
            return Err("Windows refused the private device session assignment".into());
        }
    }
    if property(node, &DEVPKEY_Device_SessionId)? != Some(session) {
        return Err("Windows did not retain this controller's session assignment".into());
    }
    Ok(())
}

struct Attachment<'a> {
    mode: Mode,
    driver: &'a Driver,
    id: &'a Identity,
    service: u16,
    attach: Request<'a>,
    nodes: Option<(u32, u32)>,
    logger: &'a Logger,
}

impl Import for Attachment<'_> {
    fn ownership(&mut self) -> Result<Option<(u32, u32)>, Fault> {
        if !self.attach.complete(0)? {
            return Ok(None);
        }
        let response = &self.attach.output;
        if response.len() != 8 {
            return Err("The USB/IP driver returned no valid attachment port".into());
        }
        let port = u32::from_le_bytes(response[4..8].try_into().unwrap());
        if self.nodes.is_none() {
            if !vhci::owns(&self.driver.inventory()?, port, self.id, self.service) {
                return Err("The USB/IP attachment identity could not be confirmed".into());
            }
            let mut matching = Vec::new();
            for hub in children(self.driver.node)? {
                for root in children(hub)? {
                    if name(root)?.starts_with("USB\\VID_054C&PID_0CE6\\")
                        && property(root, &DEVPKEY_Device_Address)? == Some(port)
                    {
                        matching.push(root);
                    }
                }
            }
            if matching.is_empty() {
                return Ok(None);
            }
            let [root] = matching[..] else {
                return Err("The USB/IP port has ambiguous device ownership".into());
            };
            bind_node(root, self.id.session)?;
            let hid = children(root)?;
            if hid.is_empty() {
                return Ok(None);
            }
            let [child] = hid[..] else {
                return Err("The imported controller exposed unexpected interfaces".into());
            };
            let collection = name(child)?;
            if !collection.starts_with("HID\\VID_054C&PID_0CE6") {
                return Err("The controller's HID collection could not be identified".into());
            }
            bind_node(child, self.id.session)?;
            let (mut status, mut problem) = (0, 0);
            // SAFETY: both output parameters are stack DWORDs.
            if unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, child, 0) } != CR_SUCCESS
                || problem != 0
                || status & DN_STARTED == 0
            {
                return Ok(None);
            }
            // A process could have opened the collection during arrival.
            // Never retry a failed exclusive probe with a shared open.
            let paths = hid::paths(Some(&collection))?;
            if paths.is_empty() {
                return Ok(None);
            }
            let [path] = paths.as_slice() else {
                return Err("The controller has ambiguous HID interfaces".into());
            };
            let probe = OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(match self.mode {
                    Mode::Exclusive | Mode::Vhf | Mode::Private => 0,
                    Mode::Sdl => FILE_SHARE_READ | FILE_SHARE_WRITE,
                })
                .open(path)
                .map_err(|error| match error.raw_os_error() {
                    Some(code) if code == ERROR_SHARING_VIOLATION as i32 =>
                        "Windows reports a sharing violation on the new HID collection. Another handle may already have access",
                    _ => "Opening the newly assigned HID collection failed",
                })?;
            if !vhci::owns(&self.driver.inventory()?, port, self.id, self.service) {
                return Err("The USB/IP attachment changed during session assignment".into());
            }
            drop(probe);
            self.nodes = Some((root, child));
        }
        let (root, child) = self.nodes.unwrap();
        // Read back both nodes for every transfer. Loss of an established
        // association retires the connection, never reassigns a reused node.
        Ok(property(root, &DEVPKEY_Device_SessionId)?
            .zip(property(child, &DEVPKEY_Device_SessionId)?))
    }
}

impl Drop for Attachment<'_> {
    fn drop(&mut self) {
        // Closing our own TCP connection unplugs the import. A port-based
        // detach could race another host process reusing that number.
        let stop = vhci::request(self.id, self.service, false);
        let result = Request::begin(self.driver, vhci::STOP, stop, 1108).and_then(Request::wait);
        if result.is_err() {
            let _ = self.logger.log_warning(
                "USB/IP retry cancellation was not confirmed",
                "The driver did not acknowledge the retiring controller's location",
                "The private listener closes and other imports are left alone",
            );
        }
    }
}

fn network(error: NetworkError) -> Fault {
    match error {
        NetworkError::Denied { reason, audit_id } => Fault(reason, Some(audit_id)),
        NetworkError::Io { audit_id, .. } => Fault(
            "The host could not open the USB/IP loopback connection",
            Some(audit_id),
        ),
    }
}

pub(super) fn run(
    link: &Link,
    cancel: &Cancellation,
    mode: Mode,
    listen: &impl Fn(&Purpose) -> NetworkResult<Box<dyn TcpServer>>,
) -> Result<(), Fault> {
    let mut session = 0;
    let mut guid = GUID::default();
    // SAFETY: both APIs write to initialized local values. Never accept
    // a WTS session, port, bus ID or serial from a remote client.
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } == 0
        || unsafe { CoCreateGuid(&mut guid) } < 0
    {
        return Err("The host could not identify the Windows session and USB attachment".into());
    }
    let id = Identity::new(session, u64::from_le_bytes(guid.data4))?;
    if mode == Mode::Sdl {
        let _ = link.logger.log_warning(
            "Multiuser SDL compatibility mode is active",
            "Windows can expose shared HID handles and Raw Input across desktops",
            "Only games using session-filtered HID enumeration should use these controllers. Other games may receive another player's input",
        );
    }
    let driver = Driver::open()?;
    driver.inventory()?;
    let listener =
        listen(&Purpose::new("Import one session controller through local USB/IP").unwrap())
            .map_err(network)?;
    let service = listener.local_addr().port();
    let mut listener = listener
        .into_polling()
        .map_err(|_| "The host cannot poll the local USB/IP listener")?;
    if link.stopped(cancel) {
        return Ok(());
    }
    let attach = Request::begin(&driver, vhci::ATTACH, vhci::request(&id, service, true), 8)?;
    let mut device = Attachment {
        mode,
        driver: &driver,
        id: &id,
        service,
        attach,
        nodes: None,
        logger: &link.logger,
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while !link.stopped(cancel) && Instant::now() < deadline {
        if let Some((_, mut connection)) = listener.try_accept().map_err(network)? {
            drop(listener);
            return usbip::serve(&mut *connection, &id, link, cancel, &mut device);
        }
        device.attach.complete(0)?;
        thread::sleep(Duration::from_millis(2));
    }
    Err("The USB/IP driver did not connect before the attachment deadline".into())
}
