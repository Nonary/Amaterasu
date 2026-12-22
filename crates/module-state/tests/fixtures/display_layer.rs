//! Two signed instances of this fixture wrap only create. Their input widths
//! distinguish an outer call, an inner forward and a replacement.
use std::collections::BTreeMap;
use vibeshine_sdk::interfaces::{
    Descriptor,
    worker::{encode, layer::wrap},
};
#[cfg(target_os = "linux")]
use vibeshine_sdk::settings::{Component, Field, FieldKind, Schema, worker};

#[cfg(target_os = "linux")]
fn verify_settings() -> std::io::Result<()> {
    worker::register(Schema {
        title: "Display layer".into(),
        fields: vec![Field {
            key: "enabled".into(),
            label: "Enabled".into(),
            description: None,
            kind: FieldKind::Boolean { default: true },
        }],
        components: vec![Component::Field {
            key: "enabled".into(),
        }],
    })
    .map_err(std::io::Error::other)?;
    assert!(
        worker::reader()
            .snapshot()
            .and_then(|s| s.get::<bool>("enabled"))
            .map_err(std::io::Error::other)?
    );
    Ok(())
}

fn main() -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    verify_settings()?;
    wrap(
        Descriptor {
            id: "example.virtual-display".into(),
            major: 1,
            minor: 1,
            client_crate: None,
            operations: vec!["create".into(), "release".into()],
        },
        |request, next, decision| {
            assert_eq!(request.operation, "create");
            assert!(request.caller.ends_with(":sample.layered-consumer"));
            let mut mode: BTreeMap<String, u16> = request.decode()?;
            let width = mode["width"];
            if width == 0 {
                *decision = vibeshine_sdk::outcome::Decision::fulfilled();
                return encode(&999);
            }
            let offset = match width {
                100 => 100,
                101 => 10,
                200 | 201 => 0,
                _ => panic!("layer saw an unexpected request or ordering"),
            };
            mode.insert("width".into(), width + 1);
            let handle: u64 = next.call(encode(&mode)?)?.parse().unwrap();
            if width == 200 {
                // Simulate losing the outer worker after the base create took effect.
                std::process::exit(0);
            }
            *decision = vibeshine_sdk::outcome::Decision::fulfilled();
            encode(&(handle + offset))
        },
    )
}
