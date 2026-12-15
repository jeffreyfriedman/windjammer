//! Fake-level G2: the adapter policy over synthetic adapter descriptions. The design gate G2 (a lavapipe-only
//! Linux CI host: `Device::open` is `Err`) is still OPEN until the wgpu backend is wired; see VERIFY.md.
mod common;
use common::info;
use wj_gpu::{check_adapter, pick_adapter, Device, DeviceKind};

#[test]
fn software_drivers_are_refused_by_name() {
    for name in ["llvmpipe (LLVM 17.0.6, 256 bits)", "Lavapipe", "SwiftShader Device", "Microsoft Basic Render Driver", "Microsoft WARP"] {
        let err = check_adapter(&info(name, "", DeviceKind::Other)).unwrap_err();
        assert!(err.contains("refusing software adapter"), "{}: {}", name, err);
        assert!(err.contains(name), "error names the adapter: {}", err);
    }
}

#[test]
fn cpu_type_is_refused_even_with_an_innocent_name() {
    let err = check_adapter(&info("Totally Fine GPU", "", DeviceKind::Cpu)).unwrap_err();
    assert!(err.contains("cpu"), "{}", err);
}

#[test]
fn software_driver_string_is_refused() {
    assert!(check_adapter(&info("Some GPU", "Mesa llvmpipe", DeviceKind::Other)).is_err());
}

#[test]
fn hardware_is_accepted() {
    for (n, k) in [("Apple M3", DeviceKind::Integrated), ("NVIDIA RTX 4090", DeviceKind::Discrete), ("Virtio GPU", DeviceKind::Virtual)] {
        assert!(check_adapter(&info(n, "", k)).is_ok(), "{}", n);
    }
}

#[test]
fn discrete_beats_integrated_and_software_is_skipped() {
    let infos = vec![
        info("llvmpipe", "", DeviceKind::Cpu),
        info("Intel UHD", "", DeviceKind::Integrated),
        info("NVIDIA RTX", "", DeviceKind::Discrete),
    ];
    assert_eq!(pick_adapter(&infos), Ok(2));
}

#[test]
fn only_software_means_no_device_and_the_error_lists_each() {
    let infos = vec![info("llvmpipe", "", DeviceKind::Cpu), info("SwiftShader", "", DeviceKind::Cpu)];
    let err = pick_adapter(&infos).unwrap_err();
    assert!(err.contains("llvmpipe") && err.contains("SwiftShader"), "{}", err);
}

#[test]
fn no_adapters_is_an_error() {
    assert!(pick_adapter(&[]).unwrap_err().contains("no GPU adapter"));
}

#[test]
fn device_new_refuses_a_software_backend() {
    let software = wj_gpu::FakeBackend::new(info("llvmpipe", "", DeviceKind::Cpu));
    let err = Device::new(Box::new(software)).err().expect("software device is refused");
    assert!(err.contains("refusing software adapter"), "{}", err);
}
