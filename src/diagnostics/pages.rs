//! The error documentation `wj docs` writes when it is given no query: every code of [`codes::CODES`], grouped by
//! category, as Markdown or HTML. The JSON form is the `errors.json` of `wj agent-index`
//! (`agent_index::write_errors_json`).

use super::codes::{self, CodeInfo};
use super::model::{Category, Severity};

fn heading(c: Category) -> &'static str {
    match c {
        Category::Syntax => "Syntax",
        Category::NameResolution => "Names",
        Category::Type => "Types",
        Category::Ownership => "Ownership",
        Category::Mutability => "Mutability",
        Category::Module => "Modules",
        Category::Lint => "Lints",
        Category::Effects => "Effects and capabilities",
        Category::Runtime => "Run time",
        Category::Internal => "Internal",
    }
}

fn severity(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
        Severity::Help => "help",
    }
}

/// Every code under its category's heading. Categories come in the order of their first code, so none can be left out.
pub fn sections() -> Vec<(&'static str, Vec<&'static CodeInfo>)> {
    let mut out: Vec<(&'static str, Vec<&'static CodeInfo>)> = Vec::new();
    for c in codes::all() {
        let h = heading(c.category);
        match out.iter_mut().find(|(name, _)| *name == h) {
            Some((_, list)) => list.push(c),
            None => out.push((h, vec![c])),
        }
    }
    out
}

/// What each page says about a code besides its title, explanation and examples: `(label, text)`.
fn facts(c: &CodeInfo) -> Vec<(&'static str, String)> {
    let mut out = vec![
        ("Severity", severity(c.severity).to_string()),
        ("Cause", c.cause.to_string()),
        ("Fix", c.fix.to_string()),
    ];
    if !c.rust_codes.is_empty() {
        out.push(("Rust codes", c.rust_codes.join(", ")));
    }
    out
}

pub fn markdown() -> String {
    let mut md =
        String::from("# Windjammer error codes\n\nEvery code `wj explain <CODE>` knows.\n\n");
    for (name, list) in sections() {
        md.push_str(&format!("## {name}\n\n"));
        for c in list {
            md.push_str(&format!(
                "### {} - {}\n\n{}\n\n",
                c.code, c.title, c.explanation
            ));
            for (label, text) in facts(c) {
                md.push_str(&format!("- **{label}:** {text}\n"));
            }
            for (label, code) in [("Wrong", c.example_bad), ("Corrected", c.example_good)] {
                // `text`: the wrong examples are no programs, nor are some corrected ones (`wj.toml` lines, shell commands);
                // tests/diagnostics_suite.rs runs the ones the front end checks
                md.push_str(&format!(
                    "\n{label}:\n\n```text\n{}\n```\n",
                    code.trim_end()
                ));
            }
            md.push('\n');
        }
    }
    md
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn anchor(heading: &str) -> String {
    heading.to_lowercase().replace(' ', "-")
}

pub fn html() -> String {
    let sections = sections();
    let mut h = format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"UTF-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n<title>Windjammer error codes</title>\n<style>\n{}</style>\n</head>\n<body>\n<header>\n<h1>Windjammer error codes</h1>\n<p>wj {}</p>\n</header>\n<nav>\n<ul>\n",
        include_str!("pages.css"),
        env!("CARGO_PKG_VERSION")
    );
    for (name, _) in &sections {
        h.push_str(&format!(
            "<li><a href=\"#{}\">{name}</a></li>\n",
            anchor(name)
        ));
    }
    h.push_str("</ul>\n</nav>\n<main>\n");
    for (name, list) in &sections {
        h.push_str(&format!(
            "<section id=\"{}\">\n<h2>{name}</h2>\n",
            anchor(name)
        ));
        for c in list {
            h.push_str(&format!("<article class=\"error\" id=\"{0}\">\n<h3>{0} - {1}</h3>\n<p class=\"explanation\">{2}</p>\n<ul>\n", c.code, escape(c.title), escape(c.explanation)));
            for (label, text) in facts(c) {
                h.push_str(&format!(
                    "<li><strong>{label}:</strong> {}</li>\n",
                    escape(&text)
                ));
            }
            h.push_str("</ul>\n<div class=\"code-comparison\">\n");
            for (class, label, code) in [
                ("bad-code", "Wrong", c.example_bad),
                ("good-code", "Corrected", c.example_good),
            ] {
                h.push_str(&format!("<div class=\"{class}\">\n<h6>{label}</h6>\n<pre><code>{}</code></pre>\n</div>\n", escape(code)));
            }
            h.push_str("</div>\n</article>\n");
        }
        h.push_str("</section>\n");
    }
    h.push_str("</main>\n</body>\n</html>\n");
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_has_every_code_once() {
        let (md, html) = (markdown(), html());
        for c in codes::all() {
            assert_eq!(
                md.matches(&format!("### {} - ", c.code)).count(),
                1,
                "{} in the Markdown page",
                c.code
            );
            assert_eq!(
                html.matches(&format!("<article class=\"error\" id=\"{}\">", c.code))
                    .count(),
                1,
                "{} in the HTML page",
                c.code
            );
        }
        assert_eq!(
            sections().iter().map(|(_, l)| l.len()).sum::<usize>(),
            codes::all().count()
        );
    }

    /// The entries hold `<`, `>` and `&` (`Vec<int>`, `&mut`): the page shows them, a browser must not read them as markup.
    #[test]
    fn the_html_page_escapes_the_entries() {
        let html = html();
        let body = html.split_once("<main>").unwrap().1;
        for tag in body
            .split('<')
            .skip(1)
            .map(|t| t.split(['>', ' ']).next().unwrap().trim_start_matches('/'))
        {
            assert!(
                [
                    "section", "h2", "article", "h3", "p", "ul", "li", "strong", "div", "h6",
                    "pre", "code", "main", "body", "html"
                ]
                .contains(&tag),
                "unescaped `<{tag}`"
            );
        }
    }
}
