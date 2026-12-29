#![allow(dead_code)]
use streaming_host_sdk::encoder::{EncoderConfig, TuningValue};
struct Feature;
impl Feature {
    fn disable(&mut self) {}
}
fn disable(feature: &mut Feature, unavailable: bool) {
    if unavailable {
        feature.disable();
    }
}
fn tuning(config: &mut EncoderConfig, unavailable: bool) {
    if unavailable {
        config
            .tuning
            .insert("amd_preanalysis".into(), TuningValue::Bool(false));
    }
}
fn main() {}
