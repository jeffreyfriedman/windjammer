//! `#[cfg(..)]` on crate items, evaluated for the features the build enables.
//!
//! `test` and `doc` are off (not part of a dependency's API); `feature = ".."` follows the enabled
//! set; `not`/`all`/`any` combine. Anything that depends on the target (`unix`, `target_os`, ...)
//! is `Unknown`: the generator reports such an item instead of assuming the host's answer is every
//! user's answer.

use std::collections::BTreeSet;
use syn::punctuated::Punctuated;
use syn::{Attribute, Meta, Token};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cfg {
    On,
    Off,
    /// Depends on something the context does not know; the text is the predicate as written.
    Unknown(String),
}

/// The `cfg` values of a target, as `rustc --print cfg` prints them (`unix`, `target_os="linux"`).
#[derive(Debug, Clone, Default)]
pub struct Target {
    bare: BTreeSet<String>,
    pairs: BTreeSet<(String, String)>,
}

impl Target {
    pub fn parse(text: &str) -> Target {
        let mut t = Target::default();
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            match line.split_once('=') {
                Some((k, v)) => {
                    t.pairs
                        .insert((k.trim().to_string(), v.trim().trim_matches('"').to_string()));
                }
                None => {
                    t.bare.insert(line.to_string());
                }
            }
        }
        t
    }

    /// The target the host is built for (the default of the `rustc` that Cargo runs, named by
    /// `RUSTC` through the toolchain's environment gateway); `None` when `rustc` cannot be run,
    /// and then every target key is `Unknown`. Each call runs `rustc --print cfg`:
    /// [`HostTarget`] keeps the answer.
    fn host() -> Option<Target> {
        let rustc = crate::toolchain::env::get("RUSTC").unwrap_or_else(|| "rustc".to_string());
        let out = std::process::Command::new(rustc)
            .args(["--print", "cfg"])
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| Target::parse(&String::from_utf8_lossy(&out.stdout)))
    }

    fn has_key(&self, key: &str) -> bool {
        self.pairs.iter().any(|(k, _)| k == key)
    }
}

/// The target the host is built for, asked of `rustc` at most once, on first use. The run that
/// plans a host owns it and hands it to every package, so it is neither a static nor asked per
/// package.
#[derive(Default)]
pub struct HostTarget(std::cell::OnceCell<Option<Target>>);

impl HostTarget {
    pub fn get(&self) -> Option<&Target> {
        self.0.get_or_init(Target::host).as_ref()
    }
}

/// What a `#[cfg]` is evaluated against: the enabled features and, when known, the target.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    pub features: &'a BTreeSet<String>,
    /// `None`: every target key is `Unknown` (the generator reports such an item instead of
    /// assuming the host's answer is every user's answer).
    pub target: Option<&'a Target>,
}

/// The combined `#[cfg]` of an item's attributes, target keys unknown.
pub fn of(attrs: &[Attribute], features: &BTreeSet<String>) -> Cfg {
    of_in(
        attrs,
        Env {
            features,
            target: None,
        },
    )
}

/// The combined `#[cfg]` of an item's attributes in `env`.
pub fn of_in(attrs: &[Attribute], env: Env<'_>) -> Cfg {
    let mut acc = Cfg::On;
    for a in attrs.iter().filter(|a| a.path().is_ident("cfg")) {
        let Meta::List(list) = &a.meta else { continue };
        let Ok(inner) = list.parse_args::<Meta>() else {
            return Cfg::Unknown(list.tokens.to_string());
        };
        acc = and(acc, eval(&inner, env));
    }
    acc
}

/// The combined value of `#[cfg(..)]` lines as written (`#[cfg(feature = "web")]`) in `env`.
pub fn of_lines(lines: &[String], env: Env<'_>) -> Cfg {
    let mut acc = Cfg::On;
    for l in lines {
        let inner = l.strip_prefix("#[cfg(").and_then(|r| r.strip_suffix(")]"));
        match inner.and_then(|t| syn::parse_str::<Meta>(t).ok()) {
            Some(m) => acc = and(acc, eval(&m, env)),
            None => return Cfg::Unknown(l.clone()),
        }
    }
    acc
}

/// Is the item compiled only for tests (`#[cfg(test)]`, `#[cfg(all(test, ..))]`)? Nothing the host
/// builds reaches it.
pub fn test_only(attrs: &[Attribute]) -> bool {
    fn only(m: &Meta) -> bool {
        let members = |l: &syn::MetaList| {
            l.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .ok()
        };
        match m {
            Meta::Path(p) => p.is_ident("test"),
            Meta::List(l) if l.path.is_ident("all") => {
                members(l).is_some_and(|v| v.iter().any(only))
            }
            Meta::List(l) if l.path.is_ident("any") => {
                members(l).is_some_and(|v| !v.is_empty() && v.iter().all(only))
            }
            _ => false,
        }
    }
    attrs
        .iter()
        .any(|a| a.path().is_ident("cfg") && a.parse_args::<Meta>().is_ok_and(|m| only(&m)))
}

fn and(a: Cfg, b: Cfg) -> Cfg {
    match (a, b) {
        (Cfg::Off, _) | (_, Cfg::Off) => Cfg::Off,
        (Cfg::Unknown(w), _) | (_, Cfg::Unknown(w)) => Cfg::Unknown(w),
        _ => Cfg::On,
    }
}

fn or(a: Cfg, b: Cfg) -> Cfg {
    match (a, b) {
        (Cfg::On, _) | (_, Cfg::On) => Cfg::On,
        (Cfg::Unknown(w), _) | (_, Cfg::Unknown(w)) => Cfg::Unknown(w),
        _ => Cfg::Off,
    }
}

/// The target keys whose value the host's `rustc` answers for every build of it (the others,
/// `panic`, `target_feature`, .., follow flags and profiles).
const TARGET_KEYS: [&str; 9] = [
    "target_os",
    "target_family",
    "target_arch",
    "target_pointer_width",
    "target_endian",
    "target_env",
    "target_vendor",
    "target_has_atomic",
    "target_abi",
];

fn eval(m: &Meta, env: Env<'_>) -> Cfg {
    let unknown = || Cfg::Unknown(format!("cfg({})", super::map::show(m)));
    let target = |on: &dyn Fn(&Target) -> Option<bool>| match env.target.and_then(on) {
        Some(true) => Cfg::On,
        Some(false) => Cfg::Off,
        None => unknown(),
    };
    match m {
        Meta::Path(p) if p.is_ident("test") || p.is_ident("doc") || p.is_ident("miri") => Cfg::Off,
        Meta::Path(p) if p.is_ident("unix") || p.is_ident("windows") => target(&|t| {
            // `unix` and `windows` are printed when set, so absent is off
            Some(t.bare.iter().any(|b| p.is_ident(b)))
        }),
        Meta::NameValue(nv) if nv.path.is_ident("feature") => match &nv.value {
            syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) => {
                if env.features.contains(&s.value()) {
                    Cfg::On
                } else {
                    Cfg::Off
                }
            }
            _ => unknown(),
        },
        Meta::NameValue(nv) => {
            let (
                Some(key),
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(v),
                    ..
                }),
            ) = (nv.path.get_ident(), &nv.value)
            else {
                return unknown();
            };
            let (key, v) = (key.to_string(), v.value());
            if !TARGET_KEYS.contains(&key.as_str()) {
                return unknown();
            }
            target(&|t| {
                t.has_key(&key)
                    .then(|| t.pairs.contains(&(key.clone(), v.clone())))
            })
        }
        Meta::List(l) => {
            let Ok(args) = l.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
            else {
                return unknown();
            };
            let vals: Vec<Cfg> = args.iter().map(|a| eval(a, env)).collect();
            if l.path.is_ident("not") && vals.len() == 1 {
                match &vals[0] {
                    Cfg::On => Cfg::Off,
                    Cfg::Off => Cfg::On,
                    Cfg::Unknown(_) => unknown(),
                }
            } else if l.path.is_ident("all") {
                vals.into_iter().fold(Cfg::On, and)
            } else if l.path.is_ident("any") {
                vals.into_iter().fold(Cfg::Off, or)
            } else {
                unknown()
            }
        }
        _ => unknown(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_of(src: &str, feats: &[&str]) -> Cfg {
        let f: syn::ItemFn = syn::parse_str(&format!("{src} fn f() {{}}")).unwrap();
        of(&f.attrs, &feats.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn evaluation() {
        assert_eq!(cfg_of("", &[]), Cfg::On);
        assert_eq!(cfg_of("#[cfg(test)]", &[]), Cfg::Off);
        assert_eq!(cfg_of("#[cfg(feature = \"std\")]", &["std"]), Cfg::On);
        assert_eq!(cfg_of("#[cfg(feature = \"std\")]", &[]), Cfg::Off);
        assert_eq!(cfg_of("#[cfg(not(feature = \"std\"))]", &[]), Cfg::On);
        assert_eq!(
            cfg_of("#[cfg(any(test, feature = \"a\"))]", &["a"]),
            Cfg::On
        );
        assert_eq!(cfg_of("#[cfg(all(unix, feature = \"a\"))]", &[]), Cfg::Off);
        assert!(matches!(cfg_of("#[cfg(unix)]", &[]), Cfg::Unknown(w) if w == "cfg(unix)"));
        assert!(matches!(
            cfg_of("#[cfg(target_os = \"linux\")]", &[]),
            Cfg::Unknown(_)
        ));
        assert_eq!(cfg_of("#[cfg(doc)]", &[]), Cfg::Off);
        assert_eq!(cfg_of("#[cfg(miri)]", &[]), Cfg::Off);
    }

    const LINUX: &str = "debug_assertions\npanic=\"unwind\"\ntarget_env=\"gnu\"\n\
        target_os=\"linux\"\ntarget_family=\"unix\"\nunix\n";

    fn cfg_in(src: &str, target: Option<&Target>) -> Cfg {
        let f: syn::ItemFn = syn::parse_str(&format!("{src} fn f() {{}}")).unwrap();
        of_in(
            &f.attrs,
            Env {
                features: &BTreeSet::new(),
                target,
            },
        )
    }

    #[test]
    fn a_known_target_decides_the_target_keys_and_nothing_else() {
        let t = Target::parse(LINUX);
        let t = Some(&t);
        assert_eq!(cfg_in("#[cfg(unix)]", t), Cfg::On);
        assert_eq!(cfg_in("#[cfg(windows)]", t), Cfg::Off);
        assert_eq!(cfg_in("#[cfg(target_os = \"linux\")]", t), Cfg::On);
        assert_eq!(cfg_in("#[cfg(target_env = \"msvc\")]", t), Cfg::Off);
        assert_eq!(
            cfg_in("#[cfg(any(windows, target_os = \"linux\"))]", t),
            Cfg::On
        );
        // a key the printout does not list, and the keys that follow flags and profiles
        assert!(matches!(
            cfg_in("#[cfg(target_vendor = \"x\")]", t),
            Cfg::Unknown(_)
        ));
        assert!(matches!(
            cfg_in("#[cfg(debug_assertions)]", t),
            Cfg::Unknown(_)
        ));
        assert!(matches!(
            cfg_in("#[cfg(panic = \"unwind\")]", t),
            Cfg::Unknown(_)
        ));
        assert!(matches!(cfg_in("#[cfg(some_flag)]", t), Cfg::Unknown(_)));
        // without a target every target key is unknown
        assert!(matches!(cfg_in("#[cfg(unix)]", None), Cfg::Unknown(_)));
        assert_eq!(cfg_in("#[cfg(not(doc))]", None), Cfg::On);
    }

    #[test]
    fn test_only_is_the_cfg_test_family() {
        let only = |src: &str| {
            let f: syn::ItemFn = syn::parse_str(&format!("{src} fn f() {{}}")).unwrap();
            test_only(&f.attrs)
        };
        assert!(
            only("#[cfg(test)]")
                && only("#[cfg(all(test, feature = \"x\"))]")
                && only("#[cfg(any(test, test))]")
        );
        assert!(
            !only("#[cfg(not(test))]")
                && !only("#[cfg(any(test, unix))]")
                && !only("#[cfg(unix)]")
                && !only("")
        );
    }
}
