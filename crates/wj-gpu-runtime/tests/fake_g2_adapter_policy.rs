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

/// A non-test build refuses software adapters: the production entry point `WgpuBackend::open` passes `false`, and the
/// build without the feature has no software code path at all (its `cfg(not(feature))` branch calls `pick_adapter`
/// only). A test build of this crate has the feature on, so this reads the source the release build compiles.
#[test]
fn a_non_test_build_refuses_software_adapters() {
    let src = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/wgpu_backend.rs")).unwrap();
    let open = &src[src.find("pub fn open() ").expect("WgpuBackend::open")..];
    let open = &open[..open.find("}").unwrap()];
    assert!(open.contains("Self::open_with(false)") && !open.contains("true"), "open() must refuse software:\n{open}");
    let at = src.find("#[cfg(not(feature = \"software-adapter-for-tests\"))]\n        let best").expect("the non-test selection branch");
    let branch = &src[at..src[at..].find("let adapter =").map(|i| at + i).unwrap()];
    assert!(branch.contains("pick_adapter(&infos)?") && !branch.contains("allowing_software"), "the non-test build must select with pick_adapter only:\n{branch}");
    let lib = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/adapter.rs")).unwrap();
    assert!(lib.contains("#[cfg(feature = \"software-adapter-for-tests\")]\npub fn pick_adapter_allowing_software"), "the software picker must stay behind the test feature");
    // the refusal itself, on the pure policy
    let infos = vec![info("llvmpipe", "", DeviceKind::Cpu), info("Microsoft Basic Render Driver", "", DeviceKind::Cpu)];
    assert!(pick_adapter(&infos).unwrap_err().contains("refusing software adapter"));
}

/// The test-only switch (feature `software-adapter-for-tests`) takes a software adapter only through its own entry
/// points; the default ones still refuse.
#[cfg(feature = "software-adapter-for-tests")]
#[test]
fn the_test_switch_admits_software_only_by_explicit_call() {
    let infos = vec![info("llvmpipe", "", DeviceKind::Cpu)];
    assert!(pick_adapter(&infos).is_err());
    assert_eq!(wj_gpu::pick_adapter_allowing_software(&infos), Ok(0));
    assert!(wj_gpu::pick_adapter_allowing_software(&[]).is_err());
    let fake = wj_gpu::FakeBackend::new(info("llvmpipe", "", DeviceKind::Cpu));
    assert!(Device::new(Box::new(fake)).is_err());
    assert!(Device::new_allowing_software(Box::new(wj_gpu::FakeBackend::new(info("llvmpipe", "", DeviceKind::Cpu)))).is_ok());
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
