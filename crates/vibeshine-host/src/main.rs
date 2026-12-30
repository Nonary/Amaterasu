mod application;

fn main() -> Result<(), streaming_host_runtime::Error> {
    application::host().run()
}
