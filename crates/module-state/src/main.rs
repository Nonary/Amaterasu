fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    streaming_host_module_state::run_operator()
}
