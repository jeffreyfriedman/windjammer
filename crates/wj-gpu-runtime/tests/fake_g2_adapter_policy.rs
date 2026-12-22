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

/// A build without the test switch has no software path at all: `WgpuBackend::open` selects with `pick_adapter`, and the
/// picker that admits software stays behind the feature and inside the crate. A test build may have the feature on, so
/// this reads the source the release build compiles; it holds on every machine, with an adapter or without.
#[test]
fn a_non_test_build_refuses_software_adapters() {
    let read = |f: &str| {
        std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(f)).unwrap()
    };
    let backend = read("src/wgpu_backend.rs");
    let open = &backend[backend.find("pub fn open() ").expect("WgpuBackend::open")..];
    let open = &open[..open.find('}').unwrap()];
    assert!(
        open.contains("WgpuBackend::open_with(pick_adapter)"),
        "open() must refuse software:\n{}",
        open
    );
    assert!(
        read("src/adapter.rs").contains(
            "#[cfg(feature = \"software-adapter-for-tests\")]\npub(crate) fn pick_adapter_allowing_software"
        ),
        "the software picker must stay behind the test feature and inside the crate"
    );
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
