//! `crate::a::b::T::new` in a test file (t-278184). With a `wj.toml` the file runs inside its package and the path
//! resolves. Without one the file is a loose script, where `crate::` names nothing: the error says so (and names the
//! fix) instead of calling the path "not implemented by the interpreter".

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::process::Command;

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn project(tag: &str, manifest: bool) -> (i32, String) {
    let dir = Scratch::new(&format!("crate-path-{tag}"));
    let w = |rel: &str, text: &str| {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    if manifest {
        w("wj.toml", "[package]\nname = \"rp\"\nversion = \"0.1.0\"\n\n[lib]\n");
    }
    w("src/lib.wj", "pub mod math\npub mod rendering\n");
    w("src/math/mod.wj", "pub mod vec3\n");
    w("src/math/vec3.wj", "pub struct Vec3 { pub x: f32, pub y: f32 }\nimpl Vec3 {\n    pub fn new(x: f32, y: f32) -> Vec3 { Vec3 { x: x, y: y } }\n}\n");
    w("src/rendering/mod.wj", "pub mod t_test\n");
    w(
        "src/rendering/t_test.wj",
        "use crate::math::vec3::Vec3\n\npub fn make() -> f32 {\n    let v = Vec3::new(1.0, 2.0)\n    v.x + v.y\n}\n\npub fn test_make() {\n    assert(make() == 3.0, \"sum\")\n}\n",
    );
    let o = Command::new(WJ)
        .args(["test", "--interpret"])
        .current_dir(dir.path())
        .env_remove("WJ_CAPS")
        .output()
        .unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    (o.status.code().unwrap_or(-1), text)
}

#[test]
fn a_crate_path_resolves_inside_a_package() {
    let (code, text) = project("with", true);
    assert_eq!(code, 0, "{text}");
    assert!(text.contains("1 passed"), "{text}");
}

#[test]
fn a_crate_path_outside_a_package_says_what_is_missing() {
    let (code, text) = project("without", false);
    assert_ne!(code, 0, "{text}");
    assert!(text.contains("`crate::math::vec3::Vec3::new` cannot be resolved"), "{text}");
    assert!(text.contains("no wj.toml in or above its directory"), "{text}");
    assert!(!text.contains("is not implemented by the interpreter"), "{text}");
}
