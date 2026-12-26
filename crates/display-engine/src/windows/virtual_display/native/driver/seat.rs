//! Session binding shared by the service and the presenting application.
use super::{
    DeviceSet, Failure, SP_DEVINFO_DATA, SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW,
};
use windows::Win32::{
    Devices::Properties::{DEVPKEY_Device_SessionId, DEVPROP_TYPE_UINT32},
    Foundation::ERROR_NOT_FOUND,
};
use windows_sys::Win32::System::RemoteDesktop::{
    ProcessIdToSessionId, WTSGetActiveConsoleSessionId,
};

pub(in super::super::super) fn current_seat() -> Result<Option<u32>, Failure> {
    let mut id = 0;
    // SAFETY: id is an initialized, writable DWORD for our own process.
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut id) } == 0 {
        return Err(Failure::Session);
    }
    classify(id)
}

pub(super) fn classify(id: u32) -> Result<Option<u32>, Failure> {
    // SAFETY: This parameterless query does not acquire a session handle.
    let console = unsafe { WTSGetActiveConsoleSessionId() };
    if matches!(console, 0 | u32::MAX) || matches!(id, 0 | u32::MAX) {
        return Err(Failure::Session);
    }
    Ok((id != console).then_some(id))
}

pub(super) fn matches(set: &DeviceSet, device: &SP_DEVINFO_DATA, id: u32) -> Result<bool, Failure> {
    let mut ty = DEVPROP_TYPE_UINT32;
    let mut bytes = [0; 4];
    let mut size = 0;
    // SAFETY: The device belongs to this set. Both outputs and the exact
    // four-byte property buffer live through this synchronous call.
    match unsafe {
        SetupDiGetDevicePropertyW(
            set.0,
            device,
            &DEVPKEY_Device_SessionId,
            &mut ty,
            Some(&mut bytes),
            Some(&mut size),
            0,
        )
    } {
        Ok(()) if ty == DEVPROP_TYPE_UINT32 && size == 4 => {
            return Ok(id == u32::from_le_bytes(bytes));
        }
        Err(e) if e.code() == ERROR_NOT_FOUND.to_hresult() => {}
        _ => return Err(Failure::Session),
    }
    // Older RemoteDisplayEnum builds omit the property. Only accept an
    // single decimal session component on the remote enumerator.
    let mut buf = [0u16; 512];
    // SAFETY: SetupAPI receives the sized slice for this device instance.
    unsafe { SetupDiGetDeviceInstanceIdW(set.0, device, Some(&mut buf), None) }
        .map_err(|_| Failure::Session)?;
    let end = buf.iter().position(|&v| v == 0).ok_or(Failure::Session)?;
    let instance = String::from_utf16(&buf[..end]).map_err(|_| Failure::Session)?;
    Ok(session_marker(&instance, id))
}

fn session_marker(instance: &str, id: u32) -> bool {
    let upper = instance.to_ascii_uppercase();
    let Some(rest) = upper.strip_prefix(r"SWD\REMOTEDISPLAYENUM\") else {
        return false;
    };
    let Some((before, after)) = rest.split_once("SESSIONID_") else {
        return false;
    };
    if matches!(id, 0 | u32::MAX)
        || !(before.is_empty() || before.ends_with('&'))
        || after.contains("SESSIONID_")
    {
        return false;
    }
    // On Windows 11 a WTS session ID of 10 is written as 0010, not 000A.
    after.split('&').next() == Some(format!("{id:04}").as_str())
}

#[test]
fn fallback_never_uses_a_substring_or_another_session() {
    let path = r"SWD\RemoteDisplayEnum\Sunshine_Remote_IddCx&SessionId_0010&UID_1";
    assert!(session_marker(path, 10));
    assert!(!session_marker(path, 16));
    assert!(!session_marker(path, 1));
    assert!(!session_marker(&path.replace("0010", "00100"), 10));
    assert!(!session_marker(&path.replace("0010", "0010X"), 10));
    assert!(!session_marker(&path.replace("0010", "000A"), 10));
    assert!(!session_marker(&path.replace("SWD", "ROOT"), 10));
    assert!(!session_marker(&format!("{path}&SessionId_0011"), 10));
    assert!(session_marker(
        r"SWD\RemoteDisplayEnum\SESSIONID_10001",
        10001
    ));
    assert!(!session_marker(r"SWD\RemoteDisplayEnum\SESSIONID_0000", 0));
}
