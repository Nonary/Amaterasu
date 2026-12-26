//! usbip-win2 v0.9.8.1, include/usbip/vhci.h at 55e1fa7f. See NOTICES.txt.
//! Encode the public x64 ABI explicitly. Never detach by a reusable port.
use super::usbip::Identity;

pub const QUERY: u32 = 0x802;
pub const STOP: u32 = 0x805;
pub const ATTACH: u32 = 0x806;
const DEVICE: usize = 1132;
pub const QUERY_SIZE: u32 = (4 + DEVICE) as u32;
pub const INVENTORY: usize = 4 + 255 * DEVICE;

fn put(dest: &mut [u8], value: &str) {
    assert!(value.len() < dest.len());
    dest[..value.len()].copy_from_slice(value.as_bytes());
}

pub fn request(id: &Identity, service: u16, attach: bool) -> Vec<u8> {
    let size: u32 = if attach { 1124 } else { 1108 };
    let mut bytes = vec![0; size as usize];
    bytes[..4].copy_from_slice(&size.to_le_bytes());
    put(&mut bytes[12..44], &id.bus);
    put(&mut bytes[44..76], &service.to_string());
    put(&mut bytes[76..1101], "127.0.0.1");
    if attach {
        put(&mut bytes[1104..1120], &id.serial);
        bytes[1120] = 1; // WSK events
    }
    bytes
}

pub fn devices(reply: &[u8]) -> Option<&[[u8; DEVICE]]> {
    let (devices, tail) = reply.get(4..)?.as_chunks::<DEVICE>();
    tail.is_empty().then_some(devices)
}

pub fn owns(reply: &[u8], port: u32, id: &Identity, service: u16) -> bool {
    let Some(list) = devices(reply) else {
        return false;
    };
    let mut found = list.iter().filter(|d| d[..4] == port.to_le_bytes());
    let Some(device) = found.next() else {
        return false;
    };
    let matches = |field: &[u8], text: &str| {
        field.starts_with(text.as_bytes()) && field.get(text.len()) == Some(&0)
    };
    port > 0
        && port <= 255
        && found.next().is_none()
        && matches(&device[8..40], &id.bus)
        && matches(&device[40..72], &service.to_string())
        && matches(&device[72..1097], "127.0.0.1")
        && device[1108..1112] == [0x4c, 5, 0xe6, 12]
        && matches(&device[1112..1128], &id.serial)
}
