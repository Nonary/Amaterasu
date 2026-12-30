use streaming_host_input_devices::{Packet, decode};
use streaming_host_sdk::stream::InputEvent;
fn main() {
    for key in [0x41u8, 0x5d] {
        for kind in [3, 4] {
            match decode(kind, &[0, key, 0x80, 0, 0, 0]) {
                Packet::Event(InputEvent::Key { usage, pressed }) => {
                    println!(
                        "{key:02x} {pressed} {usage} {}",
                        streaming_host_input::KEYS
                            .iter()
                            .find(|t| t.1 == usage)
                            .unwrap()
                            .2
                    )
                }
                Packet::Unsupported => println!("{key:02x} unsupported"),
                _ => panic!("unexpected event"),
            }
        }
    }
}
