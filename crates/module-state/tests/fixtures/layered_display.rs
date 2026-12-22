//! Probe the selected operations through the unchanged worker capability.
use vibeshine_sdk::{
    Worker,
    interfaces::{InterfaceError, Requirement, Services, call},
};

fn main() -> Result<(), InterfaceError> {
    Worker::run_with_context(|services, _, decision| {
        let api = Requirement::new("example.virtual-display", 1, 1);
        assert_eq!(services.resolve(&api)?.operations, ["create", "release"]);
        assert_eq!(
            services.invoke(&api, "resize", "null"),
            Err(InterfaceError::Denied)
        );
        let create = |width: u16| {
            call::<_, u64>(
                services,
                &api,
                "create",
                &std::collections::BTreeMap::from([("width", width), ("height", 720)]),
            )
        };
        assert_eq!(create(0)?, 999);
        for id in [1u64, 2] {
            assert_eq!(create(100)?, id + 110);
            // Release goes directly to the provider. Its ownership check proves
            // that the layered create carried this same authenticated caller.
            assert!(call::<_, bool>(services, &api, "release", &id)?);
        }
        assert_eq!(create(200), Err(InterfaceError::Unavailable));
        assert_eq!(create(100), Err(InterfaceError::Unavailable));
        assert!(call::<_, bool>(services, &api, "release", &3)?);
        assert!(!call::<_, bool>(services, &api, "release", &4)?);
        *decision = vibeshine_sdk::outcome::Decision::fulfilled();
        Ok(())
    })
}
