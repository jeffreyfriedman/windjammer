#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "codegen_tests",
    feature = "integration_tests",
))]

//! An inherent `impl T` on a type another package declares (t-ae34ee).
//!
//! Rust accepts an inherent impl only in the declaring crate (E0116, shown as WJ0099), and every caller then fails
//! with WJ0015. The block lowers to a generated extension trait: the declaring package's own modules see it through
//! the generated `mod.rs` re-exports, and a dependent package imports it (`use dep::module::Trait as _;`) from the
//! dependency's `metadata.json`.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn build(src: &Path, out: &Path, library: bool) -> Output {
    let mut args = vec!["build", src.to_str().unwrap(), "-o", out.to_str().unwrap(), "--check", "--module-file"];
    if library {
        args.push("--library");
    }
    Command::new(env!("CARGO_BIN_EXE_wj")).args(args).output().expect("run wj build")
}

fn text(o: &Output) -> String {
    format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn cross_package_inherent_impl_lowers_to_extension_trait() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();

    write(&root.join("core/wj.toml"), "[package]\nname = \"xp_core\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n");
    write(&root.join("core/src/mod.wj"), "pub mod graph\n");
    write(
        &root.join("core/src/graph.wj"),
        "pub struct Graph {\n    pub total: int,\n}\n\nimpl Graph {\n    pub fn new() -> Graph {\n        Graph { total: 0 }\n    }\n\n    pub fn add(self, n: int) {\n        self.total = self.total + n\n    }\n}\n",
    );

    write(
        &root.join("ext/wj.toml"),
        "[package]\nname = \"xp_ext\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n\n[dependencies]\nxp_core = { path = \"../core\" }\n",
    );
    write(&root.join("ext/src/mod.wj"), "pub mod optim\npub mod user\n");
    write(
        &root.join("ext/src/optim.wj"),
        "use xp_core::graph::Graph\n\nimpl Graph {\n    pub fn add_twice(self, n: int) {\n        self.add(n)\n        self.add(n)\n    }\n\n    pub fn doubled(self) -> int {\n        self.total * 2\n    }\n}\n",
    );
    // A sibling module of the extending package calls the methods: the trait reaches it through `mod.rs`.
    write(
        &root.join("ext/src/user.wj"),
        "use xp_core::graph::Graph\n\npub fn run() -> int {\n    let mut g = Graph::new()\n    g.add_twice(5)\n    g.doubled()\n}\n",
    );

    let ext_out = root.join("ext_out");
    let ext = build(&root.join("ext/src"), &ext_out, true);
    assert!(ext.status.success(), "extending package must build and compile:\n{}", text(&ext));
    let optim = fs::read_to_string(ext_out.join("optim.rs")).expect("optim.rs");
    assert!(optim.contains("pub trait GraphExt_optim"), "the impl lowers to an extension trait:\n{optim}");
    assert!(!optim.contains("impl Graph {"), "no inherent impl on the dependency's type:\n{optim}");
    let meta = fs::read_to_string(ext_out.join("metadata.json")).expect("metadata.json");
    assert!(meta.contains("optim::GraphExt_optim"), "metadata.json lists the extension trait:\n{meta}");

    // A third package calls the methods on the dependency's type: it imports the trait itself.
    write(
        &root.join("app/wj.toml"),
        "[package]\nname = \"xp_app\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[dependencies]\nxp_core = { path = \"../core\" }\nxp_ext = { path = \"../ext\" }\n",
    );
    write(
        &root.join("app/src/main.wj"),
        "use xp_core::graph::Graph\nuse xp_ext::user::run\n\nfn main() {\n    let mut g = Graph::new()\n    g.add_twice(3)\n    println(\"${g.doubled()} ${run()}\")\n}\n",
    );
    let app_out = root.join("app_out");
    let app = build(&root.join("app/src"), &app_out, false);
    assert!(app.status.success(), "dependent package must build and compile:\n{}", text(&app));
    let main_rs = fs::read_to_string(app_out.join("main.rs")).expect("main.rs");
    assert!(main_rs.contains("use xp_ext::optim::GraphExt_optim as _;"), "dependent imports the trait:\n{main_rs}");
}

/// Two dependencies extend the same type from a module of the same name (`optim` in each): their traits share the
/// name `GraphExt_optim`, and the dependent needs both in scope. An anonymous import binds no name, so neither may be
/// dropped as a duplicate.
#[test]
fn same_named_extension_traits_of_two_dependencies_are_both_imported() {
    let tmp = TempDir::new().expect("tempdir");
    let root = tmp.path();
    write(&root.join("core/wj.toml"), "[package]\nname = \"xq_core\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n");
    write(&root.join("core/src/mod.wj"), "pub mod graph\n");
    write(
        &root.join("core/src/graph.wj"),
        "pub struct Graph {\n    pub total: int,\n}\n\nimpl Graph {\n    pub fn new() -> Graph {\n        Graph { total: 0 }\n    }\n}\n",
    );
    for (pkg, method, value) in [("xq_one", "from_one", 1), ("xq_two", "from_two", 2)] {
        let dir = root.join(pkg);
        write(
            &dir.join("wj.toml"),
            &format!("[package]\nname = \"{pkg}\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[lib]\n\n[dependencies]\nxq_core = {{ path = \"../core\" }}\n"),
        );
        write(&dir.join("src/mod.wj"), "pub mod optim\n");
        write(
            &dir.join("src/optim.wj"),
            &format!("use xq_core::graph::Graph\n\nimpl Graph {{\n    pub fn {method}(self) -> int {{\n        self.total + {value}\n    }}\n}}\n"),
        );
        let built = build(&dir.join("src"), &root.join(format!("{pkg}_out")), true);
        assert!(built.status.success(), "{pkg} must build:\n{}", text(&built));
    }
    write(
        &root.join("app/wj.toml"),
        "[package]\nname = \"xq_app\"\nversion = \"0.1.0\"\nedition = \"2025\"\n\n[dependencies]\nxq_core = { path = \"../core\" }\nxq_one = { path = \"../xq_one\" }\nxq_two = { path = \"../xq_two\" }\n",
    );
    write(
        &root.join("app/src/main.wj"),
        "use xq_core::graph::Graph\nuse xq_one::optim\nuse xq_two::optim as other\n\nfn main() {\n    let g = Graph::new()\n    println(\"${g.from_one()} ${g.from_two()}\")\n}\n",
    );
    let app_out = root.join("app_out");
    let app = build(&root.join("app/src"), &app_out, false);
    let main_rs = fs::read_to_string(app_out.join("main.rs")).unwrap_or_default();
    for import in ["use xq_one::optim::GraphExt_optim as _;", "use xq_two::optim::GraphExt_optim as _;"] {
        assert!(main_rs.contains(import), "dependent must import `{import}`:\n{main_rs}");
    }
    assert!(app.status.success(), "dependent package must build and compile:\n{}", text(&app));
}
