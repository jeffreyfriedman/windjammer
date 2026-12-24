//! A parameter whose type is a trait bound (`impl Meter`, `<D: Meter>`, `where D: Meter`, `dyn Meter`) is written when the
//! body calls a method of the trait that some implementation writes through (SPEC-OWN-004). Declared `edit` and passed
//! with `edit`, the caller's value changes in the walker, the resolved interpreter and compiled Rust, and the caller's
//! variable needs `mut` (WJ0051).

#[path = "common/scratch.rs"]
mod scratch;
use scratch::Scratch;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const WJ: &str = env!("CARGO_BIN_EXE_wj");

fn interpreted(p: &Path, engine: &str) -> Output {
    Command::new(WJ).args(["run", "--interpret", "--no-lint", "--engine", engine]).arg(p).stdin(Stdio::null()).output().unwrap()
}

fn built(p: &Path, out: &Path) -> Output {
    std::fs::create_dir_all(out).unwrap();
    Command::new(WJ).args(["build", "--no-cargo", "--no-lint", "-o"]).arg(out).arg(p).stdin(Stdio::null()).output().unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

fn printed(o: Output) -> Result<String, String> {
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim_end().replace('\n', "|"))
    } else {
        Err(text(&o))
    }
}

fn compiled(p: &Path, scratch: &Scratch) -> Result<String, String> {
    let out = scratch.join("out");
    printed(built(p, &out))?;
    let bin = scratch.join("prog");
    printed(Command::new("rustc").args(["--edition", "2021", "-A", "warnings", "-o"]).arg(&bin).arg(out.join("main.rs")).output().unwrap())?;
    printed(Command::new(&bin).output().unwrap())
}

fn every_engine(p: &Path, scratch: &Scratch) -> [(&'static str, Result<String, String>); 3] {
    [("walker", printed(interpreted(p, "walker"))), ("resolved", printed(interpreted(p, "resolved"))), ("compiled", compiled(p, scratch))]
}

/// `trait` is what the trait declares, `imp` the implementation's methods; `fields` is the struct's.
fn head(decl: &str, imp: &str, copy: bool) -> String {
    let (field, _) = value(copy);
    format!("trait Meter {{\n    {decl}\n}}\nstruct Pump {{ n: int{field} }}\nimpl Meter for Pump {{\n    {imp}\n}}\n")
}

/// A struct the compiler copies, and one it moves.
fn value(copy: bool) -> (&'static str, &'static str) {
    if copy {
        ("", "Pump { n: 1 }")
    } else {
        (", tag: string", "Pump { n: 1, tag: \"a\" }")
    }
}

const WRITES: &str = "fn tick(self) { self.n += 5 }";

/// How the trait declares the method.
const DECLARED: &[(&str, &str)] = &[
    ("no_body", "fn tick(self)"),
    ("empty_body", "fn tick(self) {}"),
    ("mut_self", "fn tick(&mut self)"),
    ("mut_self_empty_body", "fn tick(&mut self) {}"),
];

/// `(name, functions, body of main, printed)`; `@` is a `Pump` literal. The variable the program changes is `p`.
const PROGRAMS: &[(&str, &str, &str, &str)] = &[
    ("impl", "fn go(edit d: impl Meter) { d.tick() }", "let mut p = @\n    go(edit p)", "6"),
    ("generic", "fn go<Dev: Meter>(edit d: Dev) { d.tick() }", "let mut p = @\n    go(edit p)", "6"),
    ("where", "fn go<Dev>(edit d: Dev) where Dev: Meter { d.tick() }", "let mut p = @\n    go(edit p)", "6"),
    ("dyn", "fn go(edit d: dyn Meter) { d.tick() }", "let mut p = @\n    go(edit p)", "6"),
    ("forwarded", "fn go(edit d: impl Meter) { d.tick() }\nfn on(edit d: impl Meter) { go(edit d) }", "let mut p = @\n    on(edit p)", "6"),
    ("forwarded_first", "fn on(edit d: impl Meter) { go(edit d) }\nfn go(edit d: impl Meter) { d.tick() }", "let mut p = @\n    on(edit p)", "6"),
    ("forwarded_generic", "fn on<Dev: Meter>(edit d: Dev) { go(edit d) }\nfn go<Dev: Meter>(edit d: Dev) { d.tick() }", "let mut p = @\n    on(edit p)", "6"),
    ("forwarded_dyn", "fn on(edit d: dyn Meter) { go(edit d) }\nfn go(edit d: dyn Meter) { d.tick() }", "let mut p = @\n    on(edit p)", "6"),
    ("recursive", "fn go(edit d: impl Meter, k: int) {\n    if k > 0 {\n        d.tick()\n        go(edit d, k - 1)\n    }\n}", "let mut p = @\n    go(edit p, 2)", "11"),
    ("twice", "fn go(edit d: impl Meter) { d.tick() }", "let mut p = @\n    go(edit p)\n    go(edit p)", "11"),
    ("element", "fn go(edit d: impl Meter) { d.tick() }", "let mut p = [@]\n    go(edit p[0])", "[0]6"),
    ("field", "struct Rig { pump: Pump }\nfn go<Dev: Meter>(edit d: Dev) { d.tick() }", "let mut p = Rig { pump: @ }\n    go(edit p.pump)", ".pump6"),
    ("field_of_parameter", "struct Rig { pump: Pump }\nfn go(edit d: impl Meter) { d.tick() }\nfn on(edit r: Rig) { go(edit r.pump) }", "let mut p = Rig { pump: @ }\n    on(edit p)", ".pump6"),
    ("element_of_parameter", "fn go(edit d: impl Meter) { d.tick() }\nfn on(edit v: Vec<Pump>) { go(edit v[0]) }", "let mut p = [@]\n    on(edit p)", "[0]6"),
    ("own_field", "struct Rig { pump: Pump }\nimpl Rig {\n    fn on(self) { go(edit self.pump) }\n}\nfn go(edit d: impl Meter) { d.tick() }", "let mut p = Rig { pump: @ }\n    p.on()", ".pump6"),
    ("method_argument", "struct Hand { k: int }\nimpl Hand {\n    fn turn(self, edit d: impl Meter) { d.tick() }\n}", "let mut p = @\n    let h = Hand { k: 1 }\n    h.turn(edit p)", "6"),
    ("associated_argument", "struct Hand { k: int }\nimpl Hand {\n    fn turn(edit d: impl Meter) { d.tick() }\n}", "let mut p = @\n    Hand::turn(edit p)", "6"),
    ("in_a_loop", "fn go(edit d: impl Meter) { d.tick() }", "let mut p = @\n    for i in 0..3 {\n        go(edit p)\n    }", "16"),
    ("generic_struct", "struct Case<Dev> { dev: Dev }\nimpl<Dev: Meter> Case<Dev> {\n    fn run(self) { self.dev.tick() }\n}", "let mut p = Case { dev: @ }\n    p.run()", ".dev6"),
    ("generic_impl", "struct Hand<Dev> { k: int, at: Option<Dev> }\nimpl<Dev: Meter> Hand<Dev> {\n    fn turn(self, edit d: Dev) { d.tick() }\n}", "let mut p = @\n    let h: Hand<Pump> = Hand { k: 1, at: None }\n    h.turn(edit p)", "6"),
    ("two_bounds", "trait Seen {\n    fn seen(self) -> int\n}\nimpl Seen for Pump {\n    fn seen(self) -> int { self.n }\n}\nfn go<Dev: Seen + Meter>(edit d: Dev) { d.tick() }", "let mut p = @\n    go(edit p)", "6"),
    ("supertrait", "trait Gauge: Meter {\n    fn gauge(self) -> int\n}\nimpl Gauge for Pump {\n    fn gauge(self) -> int { self.n }\n}\nfn go(edit d: impl Gauge) { d.tick() }", "let mut p = @\n    go(edit p)", "6"),
    ("in_text", "trait Shown {\n    fn shown(self) -> int\n}\nimpl Shown for Pump {\n    fn shown(self) -> int {\n        self.n += 5\n        self.n\n    }\n}\nfn go(edit d: impl Shown) { println(\"${d.shown()}\") }", "let mut p = @\n    go(edit p)", "6|6"),
    ("path_call", "fn go<Dev: Meter>(edit d: Dev) { Meter::tick(edit d) }", "let mut p = @\n    go(edit p)", "6"),
    ("private_copy", "fn go(d: impl Meter) {\n    let mut d = d\n    d.tick()\n}", "let mut p = @\n    go(p)", "1"),
];

/// A program of `PROGRAMS` with every `edit` taken out: the shape a function takes when nothing is changed.
fn unmarked(s: &str) -> String {
    s.replace("edit ", "")
}

fn main_of(body: &str, want: &str, copy: bool) -> (String, String) {
    let (place, want) = match want.find(|c: char| c.is_ascii_digit()) {
        Some(_) if want.starts_with("[0]") => ("[0]", &want[3..]),
        Some(i) => (&want[..i], &want[i..]),
        None => ("", want),
    };
    let body = body.replace('@', value(copy).1);
    (format!("fn main() {{\n    {body}\n    println(\"${{p{place}.n}}\")\n}}\n"), want.to_string())
}

fn differences(programs: &[(String, String, String)]) {
    let mut bad = Vec::new();
    for (name, source, want) in programs {
        let scratch = Scratch::new("trait_receivers");
        let p = scratch.join("main.wj");
        std::fs::write(&p, source).unwrap();
        for (engine, got) in every_engine(&p, &scratch) {
            if got.as_ref() != Ok(want) {
                bad.push(format!("{name} {engine}: want {want}, got {got:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn a_write_through_a_trait_method_is_the_callers_on_every_engine() {
    let mut programs = Vec::new();
    for copy in [true, false] {
        for (name, items, body, want) in PROGRAMS {
            // a moved value passed to `mut d` is a move: the copy is the Copy struct's
            if !copy && (*name == "private_copy" || *name == "in_text") {
                continue;
            }
            let (main, want) = main_of(body, want, copy);
            programs.push((format!("{name} copy={copy}"), format!("{}{items}\n{main}", head("fn tick(self)", WRITES, copy)), want));
        }
    }
    differences(&programs);
}

/// The trait's declaration says nothing of the write, has an empty body, or declares it.
#[test]
fn every_way_to_declare_the_method_is_the_same() {
    let mut programs = Vec::new();
    for (declared, decl) in DECLARED {
        for (name, items, body, want) in &PROGRAMS[..4] {
            let (main, want) = main_of(body, want, true);
            programs.push((format!("{declared} {name}"), format!("{}{items}\n{main}", head(decl, WRITES, true)), want));
        }
    }
    differences(&programs);
}

/// One implementation writes and one does not; a default body writes; an implementation writes through its own method.
#[test]
fn any_implementation_that_writes_makes_the_method_a_write() {
    let two = "struct Idle { n: int }\nimpl Meter for Idle {\n    fn tick(self) { println(\"${self.n}\") }\n}\n";
    let mut programs = Vec::new();
    for (name, items, body, _) in &PROGRAMS[..4] {
        let body = body.replace(
            "go(edit p)",
            "go(edit p)\n    let mut i = Idle { n: 9 }\n    go(edit i)",
        );
        let (main, _) = main_of(&body, "6", true);
        programs.push((
            format!("two {name}"),
            format!(
                "{}{two}{items}\n{main}",
                head("fn tick(self)", WRITES, true)
            ),
            "9|6".to_string(),
        ));
        let (main, _) = main_of(
            &body.replace("\n    let mut i = Idle { n: 9 }\n    go(edit i)", ""),
            "6",
            true,
        );
        programs.push((
            format!("default {name}"),
            format!("{}{items}\n{main}", head("fn add(self, k: int)\n    fn tick(self) { self.add(5) }", "fn add(self, k: int) { self.n += k }", true)),
            "6".to_string(),
        ));
        programs.push((
            format!("own_method {name}"),
            format!("impl Pump {{\n    fn bump(self) {{ self.n += 5 }}\n}}\n{}{items}\n{main}", head("fn tick(self)", "fn tick(self) { self.bump() }", true)),
            "6".to_string(),
        ));
    }
    differences(&programs);
}

/// No implementation writes: the parameter is read, and the caller's variable needs no `mut`. A method of the same name
/// in a trait that is not the bound says nothing.
#[test]
fn a_trait_whose_implementations_only_read_asks_for_nothing() {
    let reads = "fn tick(self) { println(\"${self.n}\") }";
    let other = "trait Other {\n    fn tick(self)\n}\nstruct Busy { n: int }\nimpl Other for Busy {\n    fn tick(self) { self.n += 5 }\n}\nfn busy(edit d: impl Other) { d.tick() }\n";
    let mut programs = Vec::new();
    for (name, items, _, _) in &PROGRAMS[..4] {
        for (kind, other) in [("alone", ""), ("homonym", other)] {
            for copy in [true, false] {
                let (main, _) = main_of("let p = @\n    go(p)\n    go(p)", "1", copy);
                programs.push((
                    format!("{name} {kind} copy={copy}"),
                    format!(
                        "{}{other}{}\n{main}",
                        head("fn tick(self)", reads, copy),
                        unmarked(items)
                    ),
                    "1|1|1".to_string(),
                ));
            }
        }
    }
    differences(&programs);
}

/// The ways a parameter is known by its bounds.
const BOUNDS: &[&str] = &["impl", "generic", "where", "dyn", "generic_impl", "two_bounds", "supertrait"];

/// A method of the same name in another trait, or of a type's own, says nothing of the bound's method.
#[test]
fn a_method_of_the_same_name_elsewhere_says_nothing() {
    let others = |body: &str| {
        let of_trait = |decl: &str| {
            format!("trait Other {{\n    {decl}\n}}\nstruct Busy {{ n: int }}\nimpl Other for Busy {{\n    fn tick(self) {{ {body} }}\n}}\nfn busy(edit d: impl Other) {{ d.tick() }}\n")
        };
        [of_trait("fn tick(self)"), of_trait("fn tick(&mut self)"), format!("struct Busy {{ n: int }}\nimpl Busy {{\n    fn tick(self) {{ {body} }}\n}}\n")]
    };
    let reads = "println(\"${self.n}\")";
    let mut programs = Vec::new();
    for (name, items, body, _) in PROGRAMS.iter().filter(|p| BOUNDS.contains(&p.0)) {
        for before in [true, false] {
            let place = |other: &str, own: String| if before { format!("{other}{own}") } else { format!("{own}{other}") };
            for (k, other) in others("self.n += 5").iter().enumerate() {
                let (main, _) = main_of(&unmarked(&body.replace("let mut p", "let p")), "1", true);
                let own = format!(
                    "{}{}\n",
                    head(
                        "fn tick(self)",
                        &format!("fn tick(self) {{ {reads} }}"),
                        true
                    ),
                    unmarked(items)
                );
                programs.push((
                    format!("{name} reads {k} {before}"),
                    place(other, own) + &main,
                    "1|1".to_string(),
                ));
            }
            for (k, other) in others(reads).iter().enumerate().filter(|(k, _)| *k != 1) {
                for decl in ["fn tick(self)", "fn tick(&mut self)"] {
                    let (main, _) = main_of(body, "6", true);
                    let own = format!("{}{items}\n", head(decl, WRITES, true));
                    programs.push((format!("{name} writes {decl} {k} {before}"), place(other, own) + &main, "6".to_string()));
                }
            }
        }
    }
    differences(&programs);
}

/// A bare call `f(x)` is a free function, never a method that happens to share its name.
#[test]
fn a_free_function_is_not_a_method_of_the_same_name() {
    let dropped = "struct G { n: int }\nimpl Drop for G {\n    fn drop(&mut self) { println(\"drop ${self.n}\") }\n}\nfn consume(g: G) {\n    drop(g)\n    println(\"consumed\")\n}\nfn main() {\n    let a = G { n: 1 }\n    consume(a)\n}\n";
    let free = format!("{}fn tick(d: Pump) {{ println(\"${{d.n}}\") }}\nfn main() {{\n    let p = Pump {{ n: 1 }}\n    tick(p)\n    println(\"${{p.n}}\")\n}}\n", head("fn tick(self)", WRITES, true));
    differences(&[("drop".to_string(), dropped.to_string(), "drop 1|consumed".to_string()), ("free".to_string(), free, "1|1".to_string())]);
}

/// A builder hands back the receiver it takes (`fn with(self) -> Self`): the caller's value is not written, and its
/// variable needs no `mut`.
#[test]
fn a_builder_hands_back_its_receiver() {
    let builds = "fn with(self, k: int) -> Self {\n        self.n += k\n        self\n    }";
    let mut bad = Vec::new();
    for function in ["fn make(d: impl Meter) -> impl Meter { d.with(5) }", "fn make<Dev: Meter>(d: Dev) -> Dev { d.with(5) }"] {
        for decl in ["fn with(self, k: int) -> Self", "fn with(self, k: int) -> Self { self }"] {
            let scratch = Scratch::new("trait_receivers_builder");
            let p = scratch.join("main.wj");
            let main = "fn main() {\n    let p = Pump { n: 1 }\n    let q = make(p)\n    println(\"${p.n}\")\n}\n";
            std::fs::write(&p, format!("{}{function}\n{main}", head(decl, builds, true))).unwrap();
            let check = Command::new(WJ).arg("check").arg(&p).stdin(Stdio::null()).output().unwrap();
            for (engine, got) in [("check", printed(check).map(|_| "1".to_string())), ("walker", printed(interpreted(&p, "walker"))), ("resolved", printed(interpreted(&p, "resolved")))] {
                if got.as_deref() != Ok("1") {
                    bad.push(format!("{function} {decl} {engine}: {got:?}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

fn refused(p: &Path, scratch: &Scratch, code: &str, what: &str) -> Vec<String> {
    let check = Command::new(WJ).arg("check").arg(p).stdin(Stdio::null()).output().unwrap();
    [("check", check), ("walker", interpreted(p, "walker")), ("resolved", interpreted(p, "resolved")), ("build", built(p, &scratch.join("refused")))]
        .into_iter()
        .filter(|(_, o)| o.status.success() || !text(o).contains(code))
        .map(|(engine, o)| format!("{what} {engine}: {}", text(&o)))
        .collect()
}

/// Without `mut`, every engine says so, and `wj fix` adds it.
#[test]
fn an_immutable_local_is_refused_by_every_engine() {
    let mut bad = Vec::new();
    for (name, items, body, want) in PROGRAMS.iter().filter(|p| p.0 != "private_copy") {
        let scratch = Scratch::new("trait_receivers_immut");
        let p = scratch.join("main.wj");
        let (main, want) = main_of(&body.replace("let mut p", "let p"), want, true);
        std::fs::write(&p, format!("{}{items}\n{main}", head("fn tick(self)", WRITES, true))).unwrap();
        bad.extend(refused(&p, &scratch, "WJ0051", name));
        Command::new(WJ).arg("fix").arg(&p).stdin(Stdio::null()).output().unwrap();
        let got = printed(interpreted(&p, "walker"));
        if got.as_ref() != Ok(&want) {
            bad.push(format!("{name} after the fix: {got:?}"));
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

/// A trait that declares `&self` refuses the writing implementation (WJ0203); a bound parameter without `edit` that is
/// written and also given away is WJ0211.
#[test]
fn what_cannot_be_the_callers_is_one_error_on_every_engine() {
    let mut bad = Vec::new();
    for (name, items, body, _) in &PROGRAMS[..4] {
        let scratch = Scratch::new("trait_receivers_ref");
        let p = scratch.join("main.wj");
        let (main, _) = main_of(body, "6", true);
        std::fs::write(&p, format!("{}{items}\n{main}", head("fn tick(&self)", WRITES, true))).unwrap();
        bad.extend(refused(&p, &scratch, "WJ0203", name));
    }
    let scratch = Scratch::new("trait_receivers_moved");
    let p = scratch.join("main.wj");
    let (main, _) = main_of("let mut p = @\n    let q = go(p)\n    println(\"${q.n}\")", "6", true);
    std::fs::write(&p, format!("{}fn go<Dev: Meter>(d: Dev) -> Dev {{\n    d.tick()\n    d\n}}\n{main}", head("fn tick(self)", WRITES, true))).unwrap();
    bad.extend(refused(&p, &scratch, "WJ0211", "returned"));
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}

/// The trait, the implementation, the function and its forwarder are in four files, the forwarder's first.
fn package(scratch: &Scratch, function: &str, forwarder: &str, imp: &str) -> PathBuf {
    let src = scratch.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(scratch.join("wj.toml"), "[package]\nname = \"meters\"\nversion = \"0.1.0\"\n").unwrap();
    for (file, body) in [
        ("meter.wj", "pub trait Meter {\n    fn tick(self)\n}\n".to_string()),
        ("pump.wj", format!("use crate::meter::Meter\npub struct Pump {{ pub n: int }}\nimpl Meter for Pump {{\n    {imp}\n}}\n")),
        ("drive.wj", format!("use crate::meter::Meter\npub {function}\n")),
        ("ahead.wj", format!("use crate::meter::Meter\nuse crate::drive::go\npub {forwarder}\n")),
        ("main.wj", "mod meter\nmod pump\nmod drive\nmod ahead\nuse crate::pump::Pump\nuse crate::ahead::on\nfn main() {\n    let mut p = Pump { n: 1 }\n    on(edit p)\n    println(\"${p.n}\")\n}\n".to_string()),
    ] {
        std::fs::write(src.join(file), body).unwrap();
    }
    src
}

fn package_compiled(src: &Path, scratch: &Scratch) -> Result<String, String> {
    let out = scratch.join("out");
    printed(built(src, &out))?;
    let (bin, lib) = (scratch.join("prog"), scratch.join("libmeters.rlib"));
    let rustc = |args: &[&str], file: &str, to: &Path| {
        printed(Command::new("rustc").args(["--edition", "2021", "-A", "warnings"]).args(args).arg("-o").arg(to).arg(out.join(file)).output().unwrap())
    };
    rustc(&["--crate-type", "lib", "--crate-name", "meters"], "lib.rs", &lib)?;
    rustc(&["--extern", &format!("meters={}", lib.display())], "main.rs", &bin)?;
    printed(Command::new(&bin).output().unwrap())
}

#[test]
fn a_write_in_another_file_is_the_callers_whatever_the_file_order() {
    let mut bad = Vec::new();
    for (name, function, forwarder) in [
        (
            "impl",
            "fn go(edit d: impl Meter) { d.tick() }",
            "fn on(edit d: impl Meter) { go(edit d) }",
        ),
        (
            "generic",
            "fn go<Dev: Meter>(edit d: Dev) { d.tick() }",
            "fn on<Dev: Meter>(edit d: Dev) { go(edit d) }",
        ),
        (
            "dyn",
            "fn go(edit d: dyn Meter) { d.tick() }",
            "fn on(edit d: dyn Meter) { go(edit d) }",
        ),
    ] {
        let scratch = Scratch::new("trait_receivers_files");
        let src = package(&scratch, function, forwarder, WRITES);
        let main = src.join("main.wj");
        for (engine, got) in [
            ("walker", printed(interpreted(&main, "walker"))),
            ("resolved", printed(interpreted(&main, "resolved"))),
            ("compiled", package_compiled(&src, &scratch)),
        ] {
            if got.as_deref() != Ok("6") {
                bad.push(format!("{name} {engine}: {got:?}"));
            }
        }
        let immutable = std::fs::read_to_string(&main).unwrap().replace("let mut p", "let p");
        std::fs::write(&main, immutable).unwrap();
        let check = Command::new(WJ).arg("check").arg(&src).stdin(Stdio::null()).output().unwrap();
        if check.status.success() || !text(&check).contains("WJ0051") {
            bad.push(format!("{name} check of an immutable caller: {}", text(&check)));
        }
        // the implementation edited from writing to reading, and back: nothing of the other answer is kept
        package(&scratch, function, forwarder, "fn tick(self) { println(\"${self.n}\") }");
        let reads = package_compiled(&src, &scratch);
        package(&scratch, function, forwarder, WRITES);
        let writes = package_compiled(&src, &scratch);
        if (reads.as_deref(), writes.as_deref()) != (Ok("1|1"), Ok("6")) {
            bad.push(format!("{name} edited: {reads:?} {writes:?}"));
        }
    }
    assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad.join("\n"));
}
