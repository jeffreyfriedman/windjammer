//! Checks for the OF0 feature census (`tests/census/mod.rs`, printed by `examples/gpu_census.rs`).
//!
//! The anti-hard-coding check: `printed_features_equal_adapter_features` renders each adapter's census document,
//! reads the `"features"` list back out of the printed text, and requires it equal to `adapter.features()` of the
//! same adapter in the same run. Mutant `census-hardcoded` (`scripts/verify-wj-gpu-mutations.sh`) makes the census
//! print a hard-coded feature set; that test must go red.
//!
//! Needs an adapter (any: hardware or software). Without one the adapter tests print SKIP, unless `WJ_REQUIRE_GPU=1`
//! makes a missing adapter a failure. The other tests need no GPU.
#![cfg(feature = "wgpu-backend")]

#[path = "census/mod.rs"]
mod census;

use census::J;

fn gpu_required() -> bool {
    matches!(std::env::var("WJ_REQUIRE_GPU").as_deref(), Ok("1") | Ok("true"))
}

#[test]
fn printed_features_equal_adapter_features() {
    let instance = census::instance();
    let found = census::adapters(&instance);
    if found.is_empty() {
        assert!(!gpu_required(), "WJ_REQUIRE_GPU=1 but the instance offers no adapter");
        eprintln!("SKIP (no adapter)");
        return;
    }
    for (i, item) in found.iter().enumerate() {
        let doc = census::census(item, i, census::Options::REPORT_ONLY).render(None);
        let printed = census::printed_features(&doc).expect("the printed document reads back");
        let actual = item.adapter.features();
        assert_eq!(
            printed,
            actual,
            "adapter {} ({}): the printed feature set is not adapter.features()",
            i,
            item.adapter.get_info().name
        );
        // Same count too: a name printed twice would hide a missing one in the fold.
        let J::Arr(names) = census::parse(&doc).unwrap().get("features").unwrap().clone() else { unreachable!() };
        assert_eq!(names.len(), actual.iter().count(), "adapter {}: printed names vs set flags", i);
    }
}

#[test]
fn adapter_line_is_the_gate_marker() {
    let instance = census::instance();
    for item in census::adapters(&instance) {
        let info = item.adapter.get_info();
        let line = census::adapter_line(&info);
        assert!(line.starts_with("GPU-CENSUS-ADAPTER: "), "{}", line);
        assert_eq!(line.matches(" | ").count(), 2, "{}", line);
        assert!(line.contains(&info.name), "{}", line);
    }
}

#[test]
fn every_wgpu_flag_round_trips_through_the_printed_list() {
    let all = wgpu::Features::all();
    let doc = J::Obj(vec![(
        "features".into(),
        J::Arr(census::feature_names(all).into_iter().map(J::Str).collect()),
    )])
    .render(None);
    assert_eq!(census::printed_features(&doc).unwrap(), all);
    assert_eq!(census::feature_names(all).len(), all.iter().count());
}

#[test]
fn an_unknown_printed_feature_name_is_an_error() {
    let doc = r#"{"features":["SHADER_F16","SHADER_F17"]}"#;
    let err = census::printed_features(doc).unwrap_err();
    assert!(err.contains("SHADER_F17"), "{}", err);
}

#[test]
fn json_round_trips_escapes_and_nesting() {
    let v = census::obj(vec![
        ("name", census::s("Apple M1 \"Pro\"\\ \n\t\u{1}")),
        ("n", census::n(42)),
        ("x", census::f(0.25)),
        ("nested", J::Arr(vec![census::obj(vec![("a", J::Bool(true)), ("b", J::Null)]), J::Arr(vec![])])),
    ]);
    assert_eq!(census::parse(&v.render(None)).unwrap(), v);
    assert_eq!(census::parse(&v.render(Some(2))).unwrap(), v);
    assert!(!v.render(None).contains('\n'), "the compact form is one line");
}

#[test]
fn limits_print_every_field_with_its_value() {
    let l = wgpu::Limits::default();
    let J::Obj(fields) = census::limits_json(&l) else { panic!("limits are an object") };
    let get = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    assert_eq!(get("max_texture_dimension_2d"), Some(census::n(l.max_texture_dimension_2d)));
    assert_eq!(get("max_buffer_size"), Some(census::n(l.max_buffer_size)));
    assert_eq!(get("max_compute_workgroups_per_dimension"), Some(census::n(l.max_compute_workgroups_per_dimension)));
    assert!(fields.len() >= 50, "only {} limit fields printed", fields.len());
}

#[test]
fn f16_conversion_is_exact_on_probe_values_and_rounds_to_even() {
    for v in census::probe_values(256, 1, "f16") {
        assert_eq!(census::f16_value(census::f16_bits(v as f32)), v);
    }
    assert_eq!(census::f16_bits(1.0), 0x3c00);
    assert_eq!(census::f16_bits(-2.0), 0xc000);
    assert_eq!(census::f16_bits(65504.0), 0x7bff);
    assert_eq!(census::f16_bits(1e6), 0x7c00);
    assert_eq!(census::f16_bits(2f32.powi(-24)), 0x0001);
    // 1 + 2^-11 is halfway between 1 and the next f16; ties go to the even mantissa (1.0).
    assert_eq!(census::f16_bits(1.0 + 2f32.powi(-11)), 0x3c00);
}

#[test]
fn mma_reference_is_column_major_a_times_b_plus_c() {
    // 2x2, column-major: A = [[1,2],[3,4]] is stored [1,3,2,4].
    let a = [1.0, 3.0, 2.0, 4.0];
    let b = [5.0, 7.0, 6.0, 8.0]; // [[5,6],[7,8]]
    let c = [1.0, 1.0, 1.0, 1.0];
    // A*B = [[19,22],[43,50]], plus 1, stored column-major.
    assert_eq!(census::mma_reference(2, &a, &b, &c), vec![20.0, 44.0, 23.0, 51.0]);
}

#[test]
fn probe_kernel_names_the_shape_and_types() {
    let w = census::probe_wgsl(16, "f16", "f32", 32);
    assert!(w.starts_with("enable f16;\nenable wgpu_cooperative_matrix;"), "{}", w);
    assert!(w.contains("coop_mat16x16<f16, A>") && w.contains("coop_mat16x16<f32, C>"), "{}", w);
    assert!(w.contains("@workgroup_size(32)") && w.contains("coopMultiplyAdd(ma, mb, mc)"), "{}", w);
    assert!(!census::probe_wgsl(8, "f32", "f32", 32).contains("enable f16"));
}
