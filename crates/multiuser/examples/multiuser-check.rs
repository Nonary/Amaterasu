//! Run on both desktops with the same privileges as their games. Test actual
//! access with separate read and write opens. Never send a report to a pad.
#[cfg(windows)]
#[path = "../src/hid.rs"]
mod hid;

// Configuration Manager may filter a foreign controller while User32 still
// publishes its path. Check both views, even if no other path was supplied.
#[cfg(windows)]
#[allow(unsafe_code)]
fn raw_input_paths() -> std::io::Result<Vec<String>> {
    use windows_sys::Win32::UI::Input::{
        GetRawInputDeviceInfoW, GetRawInputDeviceList, RAWINPUTDEVICELIST, RIDI_DEVICENAME,
        RIM_TYPEHID,
    };
    let mut result = Vec::new();
    let mut devices = [RAWINPUTDEVICELIST::default(); 512];
    let mut capacity = devices.len() as u32;
    // SAFETY: the API receives the array length and exact item size. Any
    // error or incomplete inventory makes the check inconclusive.
    let count = unsafe {
        GetRawInputDeviceList(
            devices.as_mut_ptr(),
            &mut capacity,
            size_of::<RAWINPUTDEVICELIST>() as u32,
        )
    };
    if count as usize > devices.len() {
        return Err(std::io::Error::last_os_error());
    }
    for device in devices[..count as usize]
        .iter()
        .filter(|device| device.dwType == RIM_TYPEHID)
    {
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        // SAFETY: RIDI_DEVICENAME takes a character count. Only inspect
        // entries from the list above and never close User32's handles.
        let n = unsafe {
            GetRawInputDeviceInfoW(
                device.hDevice,
                RIDI_DEVICENAME,
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if n == 0 || n as usize > buf.len() {
            return Err(std::io::Error::last_os_error());
        }
        result.push(
            String::from_utf16_lossy(&buf[..n as usize])
                .trim_end_matches('\0')
                .to_owned(),
        );
    }
    Ok(result)
}

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::fs::OpenOptions;
    use windows_sys::Win32::{
        Foundation::ERROR_ACCESS_DENIED, System::RemoteDesktop::ProcessIdToSessionId,
    };

    let mut session = 0;
    // SAFETY: the destination is an initialized DWORD.
    #[allow(unsafe_code)]
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } == 0 || session == 0 {
        return Err("Run in an interactive Windows session".into());
    }
    let controller = |path: &str| {
        let path = path.to_ascii_lowercase();
        path.starts_with(r"\\?\hid#vid_054c&pid_0ce6#")
            && path.ends_with("#{4d1e55b2-f16f-11cf-88cb-001111000030}")
            && !path[4..].contains(['\\', '/', ':'])
    };
    let mut own = Vec::new();
    for path in hid::paths(None)?.into_iter().filter(|p| controller(p)) {
        if OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .is_ok()
        {
            println!("Session {session} can open '{path}'");
            own.push(path);
        }
    }
    let raw: Vec<_> = raw_input_paths()?
        .into_iter()
        .filter(|p| controller(p))
        .collect();
    for path in &raw {
        println!("Session {session} Raw Input lists '{path}'");
    }
    if own.len() != 1 {
        return Err("Expected exactly one accessible wired DualSense. Check for a shared, missing, physical or busy controller".into());
    }
    let raw_matches = raw.len() == 1 && raw[0].eq_ignore_ascii_case(&own[0]);
    if !raw_matches {
        eprintln!("Raw Input must list only the same controller as the HID check.");
    }
    let Some(foreign) = std::env::args().nth(1) else {
        if !raw_matches {
            return Err("Raw Input visibility check failed".into());
        }
        println!("Run again with the other desktop's live HID path to test access.");
        return Ok(());
    };
    if !controller(&foreign) || own[0].eq_ignore_ascii_case(&foreign) {
        return Err("Expected the other desktop's distinct DualSense HID interface".into());
    }
    let mut denied = true;
    for read in [true, false] {
        let access = if read { "read" } else { "write" };
        match OpenOptions::new().read(read).write(!read).open(&foreign) {
            Ok(_) => {
                eprintln!("Isolation failed. This session has {access} access to the other pad");
                denied = false;
            }
            Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                println!(
                    "Windows denied {access} access to the supplied controller in session {session}"
                );
            }
            Err(e) => {
                return Err(format!(
                    "Inconclusive {access} check. Verify the other pad is still live. {e}"
                )
                .into());
            }
        }
    }
    if !denied || !raw_matches {
        return Err("Controller isolation check failed".into());
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This check requires two live Windows sessions.");
    std::process::exit(1);
}
