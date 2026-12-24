//! `wj-docs`: generate and verify documentation (see docs/CONTRIBUTING-docs.md).
//!
//!   wj-docs gen [--check]      rewrite (or verify) generated files and `wj:gen` regions
//!   wj-docs gen --out [DIR]    write the published artifacts (metrics.json, deps.md, deps.dot) to DIR (default target/docs-gen); they are never committed
//!   wj-docs check [NAME..]     run all checks (or: gen regions fences links claims freshness proposal ebnf spec-grammar)
//!   wj-docs book-extract DIR  write the book's runnable samples (scripts/book/book_samples.wj runs them)
//!   wj-docs book-regen [--wj PATH]  rewrite every `rust,generated` fence from real `wj build --no-cargo` output, and the Run links
//!   wj-docs book-uncovered     promises (registry/promises/) no book page mentions yet
//!   wj-docs changelog [--release VERSION DATE]  print the unreleased entries (registry/changelog/) as changelog
//!                              sections, or write them into CHANGELOG.md as that release and delete the entry files
//!   wj-docs update-baseline    lower ratchet baselines to the current counts; refuses to raise or add any
//!   wj-docs stamp FILE [STATUS]  set front matter `last_verified` to HEAD

use clap::CommandFactory;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[path = "../../tools/docs_truth/mod.rs"]
mod docs_truth;
#[path = "wj_cli_args.rs"]
mod wj_cli_args;

use docs_truth::{book, book_regen, changelog, bounds, claims, config, ebnf, failures, fences, freshness, genfiles, links, proposal, regions, spec_grammar, Ctx, Finding};

fn main() {
    std::panic::set_hook(Box::new(|_| {})); // the parser/lexer panic on junk snippets; checks catch it
    let args: Vec<String> = std::env::args().skip(1).collect();
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ctx = Ctx { root, cli: wj_cli_args::Cli::command() };
    if args.first().is_some_and(|a| a != "build" && a != "stamp") {
        // Published pages are build output that other commands read (book pages, llms*.txt, links); keep them current.
        if let Err(e) = genfiles::build_in_place(&ctx) {
            eprintln!("{e}");
        }
    }
    let code = match args.first().map(|s| s.as_str()) {
        Some("gen") => gen(&ctx, args.iter().any(|a| a == "--check"), out_dir(&args)),
        Some("check") => check(&ctx, &args[1..]),
        Some("update-baseline") => update_baseline(&ctx),
        Some("book-extract") if args.len() == 2 => match book::extract(&ctx, std::path::Path::new(&args[1])) {
            Ok(n) => {
                println!("{n} samples written to {}", args[1]);
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        Some("book-regen") => {
            let wj = args.iter().position(|a| a == "--wj").and_then(|i| args.get(i + 1)).map(PathBuf::from).or_else(|| std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join(format!("wj{}", std::env::consts::EXE_SUFFIX)))));
            match wj.filter(|p| p.exists()) {
                None => {
                    eprintln!("book-regen needs the compiler: pass --wj PATH (or put wj next to wj-docs)");
                    2
                }
                Some(wj) => match book_regen::regen(&ctx, &wj) {
                    Ok(report) => {
                        print!("{report}");
                        0
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        1
                    }
                },
            }
        }
        Some("book-uncovered") => {
            println!("{}", book::report_uncovered(&ctx));
            0
        }
        Some("changelog") => match args.get(1).map(|s| s.as_str()) {
            None => match changelog::render(&ctx) {
                Ok(text) => {
                    print!("{text}");
                    0
                }
                Err(p) => {
                    eprintln!("registry/changelog:\n  {}", p.join("\n  "));
                    1
                }
            },
            Some("--release") if args.len() == 4 => match changelog::release(&ctx, &args[2], &args[3]) {
                Ok(n) => {
                    println!("{n} entries written to CHANGELOG.md as {} - {}; the entry files are deleted", args[2], args[3]);
                    0
                }
                Err(p) => {
                    eprintln!("{}", p.join("\n"));
                    1
                }
            },
            _ => {
                eprintln!("usage: wj-docs changelog [--release VERSION DATE]");
                2
            }
        },
        Some("stamp") if args.len() >= 2 => match freshness::stamp(&ctx, &args[1], args.get(2).map(|s| s.as_str()).unwrap_or("current")) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        Some("build") => build(&ctx),
        _ => {
            eprintln!("usage: wj-docs build | gen [--check] [--out [DIR]] | check [gen|regions|fences|links|claims|bounds|freshness|proposal|ebnf|spec-grammar|book].. | book-extract DIR | book-regen [--wj PATH] | book-uncovered | update-baseline | stamp FILE [STATUS]");
            2
        }
    };
    std::process::exit(code);
}

/// `build`: write the published pages (reference pages, book reference pages, llms*.txt, the error-code page) in place.
/// They are listed in `.gitignore`; documents link to them and other checks read them, so every pipeline runs this first.
fn build(ctx: &Ctx) -> i32 {
    match genfiles::build_in_place(ctx) {
        Ok(changed) => {
            changed.iter().for_each(|c| println!("built {c}"));
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn report(fs: &[Finding]) -> i32 {
    for f in fs {
        eprintln!("{}", f.render());
    }
    let n = failures(fs);
    eprintln!("{n} failure(s), {} warning(s)", fs.len() - n);
    (n > 0) as i32
}

/// `--out [DIR]`: where to write the published (never committed) artifacts; DIR defaults to `target/docs-gen`.
fn out_dir(args: &[String]) -> Option<PathBuf> {
    let i = args.iter().position(|a| a == "--out")?;
    Some(match args.get(i + 1).filter(|d| !d.starts_with("--")) {
        Some(d) => PathBuf::from(d),
        None => PathBuf::from(genfiles::DEFAULT_OUT_DIR),
    })
}

fn gen(ctx: &Ctx, check_only: bool, out: Option<PathBuf>) -> i32 {
    if let Some(dir) = out {
        let dir = if dir.is_absolute() { dir } else { ctx.root.join(dir) };
        return match genfiles::write_published(ctx, &dir) {
            Ok(files) => {
                files.iter().for_each(|f| println!("wrote {f}"));
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        };
    }
    if check_only {
        let cfg = config::load(ctx);
        if let Err(e) = genfiles::build_in_place(ctx) {
            eprintln!("{e}");
            return 1;
        }
        let mut fs = genfiles::check(ctx);
        fs.extend(regions::check_all(ctx, &cfg));
        return report(&fs);
    }
    let cfg = config::load(ctx);
    let mut changed = match genfiles::write_all(ctx) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    match regions::write_all(ctx, &cfg) {
        Ok(c) => changed.extend(c),
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    }
    for c in &changed {
        println!("updated {c}");
    }
    0
}

fn check(ctx: &Ctx, which: &[String]) -> i32 {
    if let Err(e) = genfiles::build_in_place(ctx) {
        eprintln!("{e}");
        return 1;
    }
    if which.is_empty() {
        return report(&docs_truth::run_all(ctx));
    }
    let cfg = config::load(ctx);
    let mut fs = Vec::new();
    for w in which {
        match w.as_str() {
            "gen" => fs.extend(genfiles::check(ctx)),
            "regions" => fs.extend(regions::check_all(ctx, &cfg)),
            "fences" => fs.extend(fences::check_all(ctx, &cfg)),
            "links" => fs.extend(links::check_all(ctx, &cfg)),
            "claims" => fs.extend(claims::check_all(ctx, &cfg)),
            "bounds" => fs.extend(bounds::check_all(ctx, &cfg)),
            "freshness" => fs.extend(freshness::check_all(ctx, &cfg)),
            "proposal" => fs.extend(proposal::check_all(ctx)),
            "ebnf" => fs.extend(ebnf::check_all(ctx, &cfg)),
            "spec-grammar" => fs.extend(spec_grammar::check_all(ctx, &cfg)),
            "book" => fs.extend(book::check_all(ctx, &cfg)),
            other => {
                eprintln!("unknown check {other}");
                return 2;
            }
        }
    }
    report(&fs)
}

fn update_baseline(ctx: &Ctx) -> i32 {
    let cfg = config::load(ctx);
    let mut counts: BTreeMap<&'static str, BTreeMap<String, usize>> = BTreeMap::new();
    counts.insert("claims", claims::raw_counts(ctx, &cfg));
    counts.insert("fences", fences::raw_counts(ctx, &cfg));
    counts.insert("links", links::raw_counts(ctx, &cfg));
    if let Err(e) = config::check_no_increase(&cfg.baseline, &counts) {
        eprintln!("refusing to update baselines (they are ratchets: fix the documents, never raise a baseline):\n{e}");
        return 1;
    }
    let text = ctx.read(config::PATH);
    let new = format!("{}{}", config::head_without_baseline(&text), config::render_baseline(&counts));
    std::fs::write(ctx.root.join(config::PATH), new).expect("write config");
    println!("updated {}", config::PATH);
    0
}
