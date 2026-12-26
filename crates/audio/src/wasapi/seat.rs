//! Resolve the actual PnP instance, never a friendly name or an endpoint-ID
//! substring. Prefer the seat's default only if it belongs to that session.
use super::*;
use windows::Win32::{
    Devices::{
        DeviceAndDriverInstallation::*,
        FunctionDiscovery::PKEY_Device_InstanceId,
        Properties::{DEVPKEY_Device_SessionId, DEVPROP_TYPE_UINT32},
    },
    Media::Audio::{DEVICE_STATE_ACTIVE, IMMDevice},
    System::{
        Com::{CoTaskMemFree, STGM_READ, StructuredStorage::PropVariantToStringAlloc},
        RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
    },
};

pub(super) struct Owner {
    node: u32,
    session: u32,
}

fn session() -> io::Result<Option<u32>> {
    let mut id = 0;
    // SAFETY: We query only this process and its current console assignment.
    let console = unsafe {
        checked(
            "WASAPI desktop session",
            ProcessIdToSessionId(std::process::id(), &mut id),
        )?;
        WTSGetActiveConsoleSessionId()
    };
    if matches!(id, 0 | u32::MAX) || matches!(console, 0 | u32::MAX) {
        return Err(io::Error::other(
            "Windows could not verify the audio session",
        ));
    }
    Ok((id != console).then_some(id))
}

fn node(device: &IMMDevice) -> Option<u32> {
    if let Some(node) = property_node(device) {
        return Some(node);
    }
    // Remote Audio can return VT_EMPTY for PKEY_Device_InstanceId. Map the
    // complete opaque MMDevice ID to its software devnode. Only the devnode
    // session property below establishes ownership.
    // SAFETY: Copy the COM allocation before freeing it. The terminated
    // instance path remains valid for the synchronous Configuration Manager call.
    unsafe {
        let id = device.GetId().ok()?;
        let value = id.to_string();
        CoTaskMemFree(Some(id.as_ptr().cast()));
        let value = value.ok()?;
        if value.is_empty() || value.contains(['\\', '/']) {
            return None;
        }
        let instance: Vec<_> = format!("SWD\\MMDEVAPI\\{value}\0").encode_utf16().collect();
        let mut node = 0;
        let status = CM_Locate_DevNodeW(
            &mut node,
            PCWSTR(instance.as_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        );
        (status == CR_SUCCESS).then_some(node)
    }
}

fn property_node(device: &IMMDevice) -> Option<u32> {
    // SAFETY: COM supplies the instance ID and owns the PROPVARIANT. Release
    // the separate terminated string immediately after locating its devnode.
    unsafe {
        let properties = device.OpenPropertyStore(STGM_READ).ok()?;
        let value = properties.GetValue(&PKEY_Device_InstanceId).ok()?;
        let instance = PropVariantToStringAlloc(&value).ok()?;
        // VT_EMPTY converts to an empty string. CM_Locate_DevNodeW would
        // silently return the root rather than the audio device for that ID.
        if instance.is_null() || *instance.as_ptr() == 0 {
            CoTaskMemFree(Some(instance.as_ptr().cast()));
            return None;
        }
        let mut node = 0;
        let status = CM_Locate_DevNodeW(
            &mut node,
            PCWSTR(instance.as_ptr()),
            CM_LOCATE_DEVNODE_NORMAL,
        );
        CoTaskMemFree(Some(instance.as_ptr().cast()));
        (status == CR_SUCCESS).then_some(node)
    }
}

fn assigned_session(mut node: u32) -> Option<u32> {
    for _ in 0..8 {
        let mut kind = DEVPROP_TYPE_UINT32;
        let mut value = 0u32;
        let mut size = 4;
        // SAFETY: All outputs live for the synchronous call. Treat a
        // malformed or inaccessible property as unknown, never shared.
        let status = unsafe {
            CM_Get_DevNode_PropertyW(
                node,
                &DEVPKEY_Device_SessionId,
                &mut kind,
                Some((&raw mut value).cast()),
                &mut size,
                0,
            )
        };
        if status == CR_SUCCESS {
            return (kind == DEVPROP_TYPE_UINT32 && size == 4).then_some(value);
        }
        if status != CR_NO_SUCH_VALUE {
            return None;
        }
        let mut parent = 0;
        // SAFETY: parent is an initialized devnode output.
        if unsafe { CM_Get_Parent(&mut parent, node, 0) } != CR_SUCCESS || parent == node {
            return None;
        }
        node = parent;
    }
    None
}

impl Owner {
    pub(super) fn check(&self) -> io::Result<()> {
        if session()? != Some(self.session) || assigned_session(self.node) != Some(self.session) {
            return Err(io::Error::other(
                "The remote render endpoint lost its Windows session assignment",
            ));
        }
        Ok(())
    }
}

fn unique<T>(mut matches: impl Iterator<Item = T>) -> io::Result<T> {
    match (matches.next(), matches.next()) {
        (Some(item), None) => Ok(item),
        (None, _) => Err(io::Error::other(
            "No session-owned WASAPI render device was found. Shared speakers are excluded",
        )),
        _ => Err(io::Error::other(
            "Multiple render devices belong to this seat. Configure its exact audio sink",
        )),
    }
}

pub(super) fn select(
    devices: &IMMDeviceEnumerator,
    sink: Option<&[u16]>,
    isolated: bool,
) -> io::Result<(IMMDevice, Option<Owner>)> {
    let seat = if isolated { session()? } else { None };
    // SAFETY: The enumerator and returned endpoint stay in the worker's COM
    // apartment. The optional endpoint was validated and NUL terminated.
    let selected = unsafe {
        match sink {
            Some(id) => devices.GetDevice(PCWSTR(id.as_ptr())),
            None => devices.GetDefaultAudioEndpoint(eRender, eConsole),
        }
    };
    let Some(session) = seat else {
        return checked("WASAPI render endpoint selection", selected).map(|device| (device, None));
    };
    let owned = |device: IMMDevice| {
        let node = node(&device)?;
        (assigned_session(node) == Some(session)).then_some((device, Some(Owner { node, session })))
    };
    if let Some(selected) = selected.ok().and_then(owned) {
        return Ok(selected);
    }
    if sink.is_some() {
        return Err(io::Error::other(
            "The configured render device is unavailable or belongs to another Windows session",
        ));
    }
    // SAFETY: The immutable collection lives through all bounded lookups.
    unsafe {
        let list = checked(
            "WASAPI active render devices",
            devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE),
        )?;
        let count = checked("WASAPI render device count", list.GetCount())?;
        unique((0..count).filter_map(|index| list.Item(index).ok().and_then(owned)))
    }
}

#[test]
fn auto_selection_excludes_unassigned_and_ambiguous_endpoints() {
    assert!(unique(std::iter::empty::<u32>()).is_err());
    assert!(unique([3, 4].into_iter()).is_err());
    assert_eq!(unique([3].into_iter()).unwrap(), 3);
}
