//! The console owns the driver. Install a user ACL on detached, driver-owned
//! instances before the real arrival. Session tags alone can be applied too
//! late for an XInput reader that opened the controller during enumeration.
use super::*;
use crate::{GamepadEffect, Snapshot};
use vibeshine_sdk::lifecycle::{ResourceClaim, ResourceReuse};

const LOST: &str = "Windows could not verify the private VHF controller";
const SECURITY: &str = "The VHF controller access rules could not be verified";

fn detached(instance: &str) -> Result<u32, Fault> {
    let instance_id = wide(instance);
    let mut node = 0;
    // SAFETY: exact, terminated PnP instance ID saved during neutral discovery.
    unsafe {
        if CM_Locate_DevNodeW(&mut node, instance_id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL)
            != CR_NO_SUCH_DEVNODE
            || CM_Locate_DevNodeW(&mut node, instance_id.as_ptr(), CM_LOCATE_DEVNODE_PHANTOM)
                != CR_SUCCESS
            || name(node)? != instance
        {
            return Err(SECURITY.into());
        }
    }
    Ok(node)
}

fn security(node: u32) -> Result<Option<Vec<u16>>, Fault> {
    let mut data = vec![0u16; 1024];
    let mut size = (data.len() * 2) as u32;
    let mut kind = 0;
    // SAFETY: size describes the live UTF-16 destination in bytes.
    match unsafe {
        CM_Get_DevNode_PropertyW(
            node,
            &DEVPKEY_Device_SecuritySDS,
            &mut kind,
            data.as_mut_ptr().cast(),
            &mut size,
            0,
        )
    } {
        CR_NO_SUCH_VALUE => Ok(None),
        CR_SUCCESS
            if kind == DEVPROP_TYPE_SECURITY_DESCRIPTOR_STRING
                && (2..=2048).contains(&size)
                && size % 2 == 0 =>
        {
            data.truncate(size as usize / 2);
            Ok(Some(data))
        }
        _ => Err(SECURITY.into()),
    }
}

struct Policy {
    instances: Vec<String>,
    acl: Vec<u16>,
}
impl Policy {
    fn install(&mut self, instance: &str) -> Result<(), Fault> {
        let node = detached(instance)?;
        if security(node)?.is_some() {
            return Err(SECURITY.into());
        }
        // SAFETY: write only the previously unconfigured, detached slot.
        if unsafe {
            CM_Set_DevNode_PropertyW(
                node,
                &DEVPKEY_Device_SecuritySDS,
                DEVPROP_TYPE_SECURITY_DESCRIPTOR_STRING,
                self.acl.as_ptr().cast(),
                (self.acl.len() * 2) as u32,
                0,
            )
        } != CR_SUCCESS
        {
            return Err(SECURITY.into());
        }
        self.instances.push(instance.to_owned());
        self.check(node)
    }
    fn check(&self, node: u32) -> Result<(), Fault> {
        if security(node)?.as_ref() != Some(&self.acl) {
            return Err(SECURITY.into());
        }
        Ok(())
    }
    fn restore(&self, instance: &str) -> Result<(), Fault> {
        let node = detached(instance)?;
        self.check(node)?;
        // SAFETY: the exact detached instance still has the policy we set.
        if unsafe {
            CM_Set_DevNode_PropertyW(
                node,
                &DEVPKEY_Device_Security,
                DEVPROP_TYPE_EMPTY,
                null(),
                0,
                0,
            )
        } != CR_SUCCESS
            || security(node)?.is_some()
        {
            return Err(SECURITY.into());
        }
        Ok(())
    }
}

pub(crate) struct Pad {
    driver: Option<vhf::Driver>,
    id: u8,
    devices: Devices,
    policy: Policy,
    claim: Option<ResourceClaim>,
    created: bool,
}
impl Pad {
    pub(crate) fn open(session: u32, sid: &str) -> Result<Self, Fault> {
        let model = if super::session()? == session {
            Model::DualShock
        } else {
            Model::Xbox
        };
        Self::open_model(session, sid, model)
    }

    fn open_model(session: u32, sid: &str, model: Model) -> Result<Self, Fault> {
        let (mut driver, root) = connect()?;
        if !driver.supports(model.profile()) || !driver.feedback_supported() {
            return Err(LOST.into());
        }
        // Use the upper end of the pool. Never adopt an existing controller.
        let logger = Logger::stderr(crate::MODULE_ID);
        for id in (0..driver.capacity).rev() {
            let Some(mut devices) = Devices::reserve(root, id, session)? else {
                continue;
            };
            let Ok(claim) = ResourceReuse::AfterRelease(format!("Vibeshine VHF controller {id}"))
                .claim(&logger)
            else {
                continue;
            };
            devices.model = model;
            let mut pad = Self {
                driver: Some(driver),
                id,
                devices,
                claim: Some(claim),
                created: false,
                policy: Policy {
                    instances: Vec::new(),
                    acl: wide(&format!("D:P(A;;GA;;;SY)(A;;GWGR;;;{sid})")),
                },
            };
            pad.create()?;
            let (p, h) = pad.pair()?;
            let ids = [p.instance.clone(), h.instance.clone()];
            pad.remove()?;
            // A prior host may have gone away without completing its unwind.
            // Do not replace a pre-existing policy or bind its slot to a
            // new player. The discovery controller has already retired.
            if security(detached(&ids[0])?)?.is_some() || security(detached(&ids[1])?)?.is_some() {
                let _ = logger.log_warning(
                    "Skipped a reserved VHF controller",
                    "A detached VHF instance already has an access rule",
                    "The original rule stays in place. The broker tries another slot",
                );
                driver = pad.driver.take().unwrap();
                continue;
            }
            for id in &ids {
                pad.policy.install(id)?;
            }
            pad.devices.pad = None;
            pad.devices.hid = None;
            pad.devices.assigned_at = None;
            pad.create()?;
            let (p, h) = pad.pair()?;
            if p.instance != ids[0] || h.instance != ids[1] {
                return Err("The VHF device identity changed on reattachment".into());
            }
            pad.policy.check(p.dev)?;
            pad.policy.check(h.dev)?;
            pad.devices.verify()?;
            return Ok(pad);
        }
        Err("No dedicated VHF controller slot is available".into())
    }
    fn pair(&self) -> Result<(&Node, &Node), Fault> {
        Ok((
            self.devices.pad.as_ref().ok_or(LOST)?,
            self.devices.hid.as_ref().ok_or(LOST)?,
        ))
    }
    fn create(&mut self) -> Result<(), Fault> {
        self.driver
            .as_ref()
            .unwrap()
            .create(self.id, self.devices.model.profile())
            .map_err(|_| "VHF could not create the private VHF controller")?;
        self.created = true;
        // Give PnP time to discard the devnode's old transient session
        // value. Discovery is neutral. A real pad already has its ACL.
        thread::sleep(Duration::from_millis(90));
        let start = Instant::now();
        while !self.devices.attach_for(true)? {
            if start.elapsed() > Duration::from_secs(3) {
                return Err(if self.devices.pad.is_none() {
                    "VHF did not report the managed VHF device"
                } else if self.devices.hid.is_none() {
                    "VHF did not report the HID collection"
                } else if self.policy.instances.is_empty() {
                    "The discovery HID interface did not start"
                } else {
                    "The protected HID interface did not start"
                }
                .into());
            }
            if self.devices.hid.is_some() {
                thread::sleep(Duration::from_millis(2));
            } else {
                thread::yield_now();
            }
        }
        self.devices.verify()
    }
    fn remove(&mut self) -> Result<(), Fault> {
        if self.created {
            self.driver
                .as_ref()
                .unwrap()
                .destroy(self.id)
                .map_err(|_| "VHF could not remove the private VHF controller")?;
            self.created = false;
            self.devices.detached()?;
            thread::sleep(Duration::from_millis(60));
        }
        Ok(())
    }
    pub(crate) fn write(&self, snapshot: Snapshot) -> Result<(), Fault> {
        self.devices.verify()?;
        self.driver
            .as_ref()
            .unwrap()
            .state(self.id, snapshot)
            .map_err(|_| "VHF rejected the gamepad state".into())
    }
    pub(crate) fn poll(&self) -> Result<Option<[u16; 2]>, Fault> {
        self.devices.verify()?;
        let mut motors = None;
        self.driver
            .as_ref()
            .unwrap()
            .poll(self.id, |e| {
                if let GamepadEffect::Rumble { low, high } = e {
                    motors = Some([low, high]);
                }
            })
            .map_err(|_| "VHF could not read the gamepad motors")?;
        Ok(motors)
    }
}
impl Drop for Pad {
    fn drop(&mut self) {
        let mut ok = self.remove().is_ok();
        drop(self.driver.take());
        for instance in self.policy.instances.iter().rev() {
            ok &= self.policy.restore(instance).is_ok();
        }
        if ok {
            self.claim.take().unwrap().confirm_release();
        } else {
            let _ = Logger::stderr(crate::MODULE_ID).log_warning(
                "VHF controller cleanup incomplete",
                LOST,
                "This slot remains reserved. Other devices are unchanged",
            );
        }
    }
}

// An explicit operator selection. Never disable hardware or change access
// rules for a physical controller. Tag only a single XInput HID collection.
// Keep the assignment for the last managed desktop. Serialize the last
// restoration with another desktop starting in the same console host.
pub(crate) struct ConsolePad(());
static CONSOLE: std::sync::Mutex<Option<(Physical, usize)>> = std::sync::Mutex::new(None);

impl ConsolePad {
    pub(crate) fn bind() -> Result<Option<Self>, Fault> {
        let mut current = CONSOLE.lock().map_err(|_| LOST)?;
        if let Some((pad, leases)) = current.as_mut() {
            if Physical::locate(&pad.instance)? != Some(pad.dev)
                || session()? != pad.session
                || property(pad.dev, &DEVPKEY_Device_SessionId)? != Some(pad.session)
            {
                return Err(LOST.into());
            }
            *leases += 1;
        } else if let Some(pad) = Physical::bind()? {
            *current = Some((pad, 1));
        } else {
            return Ok(None);
        }
        Ok(Some(Self(())))
    }
}

impl Drop for ConsolePad {
    fn drop(&mut self) {
        let mut current = CONSOLE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, leases)) = current.as_mut() {
            *leases -= 1;
            if *leases == 0 {
                drop(current.take());
            }
        }
    }
}

struct Physical {
    dev: u32,
    session: u32,
    instance: String,
    owned: bool,
}
impl Physical {
    fn locate(instance: &str) -> Result<Option<u32>, Fault> {
        let mut dev = 0;
        // SAFETY: a single terminated instance, no wildcards.
        match unsafe {
            CM_Locate_DevNodeW(&mut dev, wide(instance).as_ptr(), CM_LOCATE_DEVNODE_NORMAL)
        } {
            CR_NO_SUCH_DEVNODE => Ok(None),
            CR_SUCCESS if name(dev)? == instance => Ok(Some(dev)),
            _ => Err(LOST.into()),
        }
    }
    pub(crate) fn bind() -> Result<Option<Self>, Fault> {
        let Ok(id) = std::env::var("VIBESHINE_CONSOLE_GAMEPAD") else {
            return Ok(None);
        };
        let instance = id.to_ascii_uppercase();
        if !instance.starts_with(r"HID\VID_")
            || !instance.contains(r"&IG_00\")
            || instance.len() > 200
            || instance.contains('\0')
        {
            return Err(LOST.into());
        }
        let Some(dev) = Self::locate(&instance)? else {
            return Err(LOST.into());
        };
        let mut parent = 0;
        // SAFETY: require a direct USB function, never a virtual pad or a hub.
        if unsafe { CM_Get_Parent(&mut parent, dev, 0) } != CR_SUCCESS
            || !name(parent)?.starts_with(r"USB\VID_")
        {
            return Err(LOST.into());
        }
        let session = session()?;
        let mut pad = Self {
            dev,
            session,
            instance,
            owned: false,
        };
        if property(dev, &DEVPKEY_Device_SessionId)?.is_none() {
            pad.owned = true;
            bind_node(dev, session)?;
        }
        if property(dev, &DEVPKEY_Device_SessionId)? != Some(session) {
            return Err(LOST.into());
        }
        Ok(Some(pad))
    }
    fn restore(&self) -> Result<(), Fault> {
        let Some(node) = Self::locate(&self.instance)? else {
            return Ok(());
        };
        if node != self.dev || property(node, &DEVPKEY_Device_SessionId)? != Some(self.session) {
            return Err(LOST.into());
        }
        // SAFETY: checked the node and exactly the assignment installed here.
        if unsafe {
            CM_Set_DevNode_PropertyW(
                node,
                &DEVPKEY_Device_SessionId,
                DEVPROP_TYPE_EMPTY,
                null(),
                0,
                0,
            )
        } != CR_SUCCESS
            || property(node, &DEVPKEY_Device_SessionId)?.is_some()
        {
            return Err(LOST.into());
        }
        Ok(())
    }
}
impl Drop for Physical {
    fn drop(&mut self) {
        if self.owned && self.restore().is_err() {
            let _ = Logger::stderr(crate::MODULE_ID).log_warning(
                "Console controller restoration incomplete",
                LOST,
                "Check the original controller. Other devices are unchanged",
            );
        }
    }
}

#[test]
#[ignore = "requires an idle Windows console and the installed Vibeshine driver"]
fn managed_neutral() {
    let sid = account(&std::env::var("USERNAME").unwrap()).unwrap();
    let user = crate::windows::session_pad::sid_text(&sid).unwrap();
    let session =
        unsafe { windows_sys::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId() };
    assert!(!matches!(session, 0 | u32::MAX));
    for model in [Model::DualShock, Model::Xbox] {
        let pad = Pad::open_model(session, &user, model).unwrap();
        pad.write(Snapshot::default()).unwrap();
        pad.poll().unwrap();
        let ids = pad.policy.instances.clone();
        drop(pad);
        for instance in ids {
            let node = detached(&instance).unwrap();
            assert_eq!(security(node).unwrap(), None);
            assert_eq!(property(node, &DEVPKEY_Device_SessionId).unwrap(), None);
        }
    }
}
