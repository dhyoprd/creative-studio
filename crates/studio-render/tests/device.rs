//! The one device `studio-render` owns, as a presenter takes it (ADR-0011).

use studio_render::{Renderer, shared_device};

#[test]
fn every_taker_gets_the_same_device() {
    let first = shared_device().expect("a device");
    // Compositing opens nothing of its own.
    let _renderer = Renderer::new();
    let second = shared_device().expect("a device");

    assert_eq!(first.instance, second.instance);
    assert_eq!(first.adapter, second.adapter);
    assert_eq!(first.device, second.device);
    assert_eq!(first.queue, second.queue);
}

#[test]
fn the_device_can_hold_what_its_adapter_can_show() {
    let gpu = shared_device().expect("a device");

    assert_eq!(
        gpu.device.limits().max_texture_dimension_2d,
        gpu.adapter.limits().max_texture_dimension_2d
    );
}
