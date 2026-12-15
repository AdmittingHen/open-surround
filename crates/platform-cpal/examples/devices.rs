// SPDX-License-Identifier: AGPL-3.0-only
//! Print the devices Open Surround can see.
fn main() {
    println!("outputs:");
    for d in platform_cpal::output_devices() {
        println!("  {} — {} ch @ {} Hz", d.name, d.channels, d.sample_rate);
    }
    println!("inputs:");
    for d in platform_cpal::input_devices() {
        println!("  {} — {} ch @ {} Hz", d.name, d.channels, d.sample_rate);
    }
    println!("default output: {:?}", platform_cpal::default_output_name());
}
