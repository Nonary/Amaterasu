mod application;

const WEB_ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../web/dist");

fn main() -> Result<(), streaming_host_runtime::Error> {
    application::host().run()
}
