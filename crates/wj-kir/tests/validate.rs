//! One malformed fixture per `validate` rule, rejected with that rule, and its accepted near miss.

mod common;

use wj_kir::{parse, print, validate, Rule};

/// The fixture stems of `rule`: `<rule>` and every `<rule>.<case>`, each a `.bad.kir` that breaks the rule (one
/// fixture per distinct reason) and a `.ok.kir` near miss.
fn stems(rule: Rule) -> Vec<String> {
    let mut out: Vec<String> = common::all_in("rules")
        .into_iter()
        .filter_map(|(rel, _)| {
            let stem = rel
                .strip_prefix("rules/")?
                .strip_suffix(".bad.kir")?
                .to_string();
            (stem.split('.').next() == Some(rule.name())).then_some(stem)
        })
        .collect();
    out.sort();
    out
}

fn check_rule(rule: Rule) {
    let all = stems(rule);
    assert!(
        all.iter().any(|s| s == rule.name()),
        "rule {} has no {0}.bad.kir",
        rule.name()
    );
    for stem in all {
        let ok = common::read(&format!("rules/{stem}.ok.kir"));
        let ok = parse(&ok).unwrap_or_else(|e| panic!("{stem}.ok.kir: {e}"));
        if let Err(e) = validate(&ok) {
            panic!("{stem}.ok.kir (the near miss) must validate, got: {e}");
        }
        let bad = common::read(&format!("rules/{stem}.bad.kir"));
        let bad = parse(&bad).unwrap_or_else(|e| panic!("{stem}.bad.kir: {e}"));
        match validate(&bad) {
            Err(e) => assert_eq!(
                e.rule, rule,
                "{stem}.bad.kir was rejected for the wrong reason: {e}"
            ),
            Ok(()) => panic!(
                "{stem}.bad.kir was accepted; it must break rule {}",
                rule.name()
            ),
        }
    }
}

macro_rules! rule_tests {
    ($($test:ident => $rule:ident,)*) => {
        $(
            #[test]
            fn $test() {
                check_rule(Rule::$rule);
            }
        )*

        #[test]
        fn validate_every_rule_has_a_fixture_test() {
            let tested = [$(Rule::$rule),*];
            for rule in Rule::ALL {
                assert!(tested.contains(rule), "rule {} has no fixture test", rule.name());
                let test = format!("validate_rule_{}", rule.name().replace('-', "_"));
                assert!([$(stringify!($test)),*].contains(&test.as_str()), "rule {} needs the test {test}", rule.name());
            }
            assert_eq!(tested.len(), Rule::ALL.len());
        }
    };
}

rule_tests! {
    validate_rule_kernel_name => KernelName,
    validate_rule_group_size => GroupSize,
    validate_rule_subgroup_size => SubgroupSize,
    validate_rule_too_many_bindings => TooManyBindings,
    validate_rule_mem_size => MemSize,
    validate_rule_mem_type => MemType,
    validate_rule_nesting_depth => NestingDepth,
    validate_rule_value_numbering => ValueNumbering,
    validate_rule_operand_undefined => OperandUndefined,
    validate_rule_no_such_memory => NoSuchMemory,
    validate_rule_no_such_param => NoSuchParam,
    validate_rule_operand_type => OperandType,
    validate_rule_storage_arithmetic => StorageArithmetic,
    validate_rule_const_bits => ConstBits,
    validate_rule_block_size => BlockSize,
    validate_rule_index_type => IndexType,
    validate_rule_narrowing_needs_rounding => NarrowingNeedsRounding,
    validate_rule_exact_conversion_has_rounding => ExactConversionHasRounding,
    validate_rule_conversion_mode => ConversionMode,
    validate_rule_storage_conversion => StorageConversion,
    validate_rule_mem_access => MemAccess,
    validate_rule_store_to_readonly => StoreToReadonly,
    validate_rule_index_out_of_bounds => IndexOutOfBounds,
    validate_rule_atomic_space => AtomicSpace,
    validate_rule_atomic_type => AtomicType,
    validate_rule_ordering => Ordering,
    validate_rule_scope => Scope,
    validate_rule_barrier_divergent => BarrierDivergent,
    validate_rule_subgroup_divergent => SubgroupDivergent,
    validate_rule_fragment_divergent => FragmentDivergent,
    validate_rule_loop_step => LoopStep,
    validate_rule_yield_mismatch => YieldMismatch,
    validate_rule_mma_shape => MmaShape,
    validate_rule_frag_role => FragRole,
    validate_rule_frag_type => FragType,
    validate_rule_frag_shape => FragShape,
    validate_rule_profile_chunk => ProfileChunk,
    validate_rule_profile_mma => ProfileMma,
    validate_rule_profile_reduction => ProfileReduction,
    validate_rule_fault_code => FaultCode,
}

/// Every rule fixture file belongs to a rule and comes in a pair.
#[test]
fn validate_rule_fixtures_name_known_rules() {
    let files = common::all_in("rules");
    for (rel, _) in &files {
        let stem = rel.trim_start_matches("rules/");
        let (stem, kind) = stem
            .strip_suffix(".ok.kir")
            .map(|r| (r, "ok"))
            .or_else(|| stem.strip_suffix(".bad.kir").map(|r| (r, "bad")))
            .unwrap_or_else(|| {
                panic!("{rel}: a rule fixture is <rule>[.<case>].ok.kir or <rule>[.<case>].bad.kir")
            });
        let rule = stem.split('.').next().unwrap_or(stem);
        assert!(
            Rule::from_name(rule).is_some(),
            "{rel}: no rule named {rule}"
        );
        let other = if kind == "ok" { "bad" } else { "ok" };
        assert!(
            files
                .iter()
                .any(|(r, _)| r == &format!("rules/{stem}.{other}.kir")),
            "{rel} has no .{other}.kir pair"
        );
    }
    let pairs: usize = Rule::ALL.iter().map(|r| stems(*r).len()).sum();
    assert_eq!(files.len(), 2 * pairs);
}

#[test]
fn validate_accepts_the_corpus() {
    for (rel, text) in common::all_in("valid") {
        let k = parse(&text).unwrap_or_else(|e| panic!("{rel}: {e}"));
        if let Err(e) = validate(&k) {
            panic!("{rel}: {e}");
        }
    }
}

/// `validate` trusts nothing: every kernel that parses gets an answer, never a panic. Drop each line of each fixture,
/// and renumber each value reference, and validate whatever still parses; each of those prints back to its text.
#[test]
fn validate_never_panics_on_edited_fixtures() {
    let mut files = common::all_in("valid");
    files.extend(common::all_in("rules"));
    let mut checked = 0;
    for (_, text) in files {
        let lines: Vec<&str> = text.lines().collect();
        for i in 0..lines.len() {
            let mut edits = Vec::new();
            let mut dropped = lines.clone();
            dropped.remove(i);
            edits.push(dropped.join("\n") + "\n");
            for (from, to) in [
                ("%0", "%1"),
                ("%1", "%0"),
                ("%2", "%9"),
                ("@0", "@1"),
                ("u32", "f32"),
                ("f16", "i8"),
            ] {
                if lines[i].contains(from) {
                    let mut edited = lines.clone();
                    let new = lines[i].replacen(from, to, 1);
                    edited[i] = &new;
                    edits.push(edited.join("\n") + "\n");
                }
            }
            for e in edits {
                if let Ok(k) = parse(&e) {
                    let _ = validate(&k);
                    // Every text the parser takes is canonical: printing it gives it back.
                    assert_eq!(print(&k), e, "print(parse(t)) != t for an edited fixture");
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 100, "only {checked} edited kernels parsed");
}

#[test]
fn validate_reports_where() {
    let bad = parse(&common::read("rules/fault-code.bad.kir")).expect("parses");
    let e = validate(&bad).expect_err("rejected");
    assert_eq!(e.at, 2);
    assert_eq!(e.to_string(), "invalid kernel (fault-code) at statement 2");
    let bad = parse(&common::read("rules/group-size.bad.kir")).expect("parses");
    assert_eq!(
        validate(&bad).expect_err("rejected").to_string(),
        "invalid kernel (group-size) in the header"
    );
}
