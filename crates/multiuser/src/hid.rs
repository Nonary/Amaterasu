//! Query live HID interfaces for a specific collection or for a local access check.
#![allow(unsafe_code)]

use std::ptr::null;
use windows_sys::{Win32::Devices::DeviceAndDriverInstallation::*, core::GUID};

const HID: GUID = GUID::from_u128(0x4d1e55b2_f16f_11cf_88cb_001111000030);

pub fn paths(instance: Option<&str>) -> Result<Vec<String>, &'static str> {
    let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
    let name = instance.map(|s| s.encode_utf16().chain([0]).collect::<Vec<_>>());
    let node = name.as_ref().map_or(null(), |s| s.as_ptr());
    let mut size = 0;
    // SAFETY: name, if supplied, is terminated and owned here. CM reports
    // and receives capacities in WCHARs. Reject a concurrent resize.
    unsafe {
        if CM_Get_Device_Interface_List_SizeW(&mut size, &HID, node, flags) != CR_SUCCESS
            || !(1..=65536).contains(&size)
        {
            return Err("Windows could not measure the HID interface list");
        }
        let mut paths = vec![0u16; size as usize];
        if CM_Get_Device_Interface_ListW(&HID, node, paths.as_mut_ptr(), size, flags) != CR_SUCCESS
            || paths.last() != Some(&0)
        {
            return Err("The HID interface list changed during enumeration");
        }
        paths
            .split(|c| *c == 0)
            .take_while(|s| !s.is_empty())
            .map(|s| String::from_utf16(s).map_err(|_| "The HID interface path was invalid"))
            .collect()
    }
}
