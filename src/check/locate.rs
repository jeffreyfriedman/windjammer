//! Turning the parser's AST locations into precise source spans.
//!
//! The parser stamps most expressions with the location of the token *after* the expression
//! (taken once it has been consumed); a few use the start. Rather than depend on which, every
//! lookup first tries the text at the location and then searches backwards.

use crate::diagnostics::{SourceIndex, Span};
use crate::parser::{Literal, SourceLocation};

const LOOKBACK: usize = 600;

pub struct Locator<'a> {
    pub ix: &'a SourceIndex<'a>,
    /// Byte ranges that are comments or the literal text of strings (not `${..}` bodies): a name
    /// that only occurs there is not a use of that name.
    masked: Vec<(usize, usize)>,
}

/// Where the character literal whose opening quote is at `at` closes (`'"'`, `'{'`, `'\''`); `None` for a lifetime.
fn char_literal(text: &str, at: usize) -> Option<usize> {
    let mut inside = text[at + 1..].char_indices();
    let (_, first) = inside.next()?;
    let next = if first == '\\' {
        inside.next()?;
        inside.find(|&(_, c)| c == '\'' || c == '\n')
    } else {
        inside.next()
    };
    next.filter(|&(_, c)| c == '\'').map(|(i, _)| at + 1 + i)
}

/// Comment, string-literal and character-literal byte ranges of `text` (`//`, nested `/* */`, `"..."` with escapes,
/// `r#"..."#`, `'"'`); the code inside `${..}` of a string stays visible.
pub fn masked_ranges(text: &str) -> Vec<(usize, usize)> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    // stack of open interpolation depths: each entry is the brace depth inside a `${`
    let mut interp: Vec<usize> = Vec::new();
    // Scan a string body starting after its opening quote; returns the index after the closing quote
    // or the index of an interpolation start (`${`), pushing the mask for the literal part.
    fn string_body(b: &[u8], mut i: usize, out: &mut Vec<(usize, usize)>, interp: &mut Vec<usize>) -> usize {
        let start = i;
        while i < b.len() {
            match b[i] {
                b'\\' => i += 2,
                b'"' => {
                    out.push((start, i));
                    return i + 1;
                }
                b'$' if b.get(i + 1) == Some(&b'{') && b.get(i + 2) != Some(&b'"') => {
                    out.push((start, i));
                    interp.push(0);
                    return i + 2;
                }
                _ => i += 1,
            }
        }
        out.push((start, b.len()));
        b.len()
    }
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                let end = text[i..].find('\n').map_or(b.len(), |n| i + n);
                out.push((i, end));
                i = end;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let (mut depth, mut j) = (1, i + 2);
                while j < b.len() && depth > 0 {
                    if b[j] == b'/' && b.get(j + 1) == Some(&b'*') {
                        depth += 1;
                        j += 2;
                    } else if b[j] == b'*' && b.get(j + 1) == Some(&b'/') {
                        depth -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                out.push((i, j));
                i = j;
            }
            b'"' => i = string_body(b, i + 1, &mut out, &mut interp),
            b'\'' => match char_literal(text, i) {
                Some(end) => {
                    out.push((i + 1, end));
                    i = end + 1;
                }
                // a lifetime or a loop label
                None => i += 1,
            },
            b'{' if !interp.is_empty() => {
                *interp.last_mut().unwrap() += 1;
                i += 1;
            }
            b'}' if !interp.is_empty() => {
                if *interp.last().unwrap() == 0 {
                    interp.pop();
                    i = string_body(b, i + 1, &mut out, &mut interp);
                } else {
                    *interp.last_mut().unwrap() -= 1;
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn whole_word_at(text: &str, at: usize, word: &str) -> bool {
    text.get(at..).is_some_and(|t| t.starts_with(word))
        && !text[..at].chars().next_back().is_some_and(is_word)
        && !text[at + word.len()..].chars().next().is_some_and(is_word)
}

/// Where the identifier whose word starts at byte `at` of `text` starts as it is written: before its `r#`, if it has one.
/// A name carries no prefix (`lexer`), so whoever finds one in the text and marks or edits it there starts from here.
pub fn written_start(text: &[u8], at: usize) -> usize {
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || !c.is_ascii();
    match at.checked_sub(2) {
        Some(p) if text.get(p..at) == Some(b"r#") && (p == 0 || !word(text[p - 1])) => p,
        _ => at,
    }
}

impl<'a> Locator<'a> {
    pub fn new(ix: &'a SourceIndex<'a>) -> Self {
        Self { ix, masked: masked_ranges(ix.text()) }
    }

    fn is_masked(&self, at: usize) -> bool {
        self.masked.iter().any(|&(s, e)| at >= s && at < e)
    }

    fn word_here(&self, at: usize, word: &str) -> bool {
        whole_word_at(self.ix.text(), at, word) && !self.is_masked(at)
    }

    /// The identifier whose word is at `at`, as it is written (`r#x` for the name `x`).
    fn name_span(&self, at: usize, word: &str) -> Span {
        self.ix.span(written_start(self.ix.text().as_bytes(), at), at + word.len())
    }

    fn offset(&self, loc: &SourceLocation) -> Option<usize> {
        // A token's recorded location is where the previous token ended (before any whitespace),
        // 1-based; a location taken after consuming an expression is where it ended.
        loc.as_ref().map(|l| self.ix.offset(l.line, l.column))
    }

    /// Span of the identifier `word` that the AST location refers to.
    pub fn word(&self, loc: &SourceLocation, word: &str) -> Option<Span> {
        let text = self.ix.text();
        let off = self.offset(loc)?;
        for at in [self.ix.skip_ws(off), off] {
            if self.word_here(at, word) {
                return Some(self.name_span(at, word));
            }
        }
        let lo = off.saturating_sub(LOOKBACK);
        let lo = (lo..=off).find(|&i| text.is_char_boundary(i))?;
        let hay = &text[lo..off.min(text.len())];
        let mut best = None;
        for (i, _) in hay.match_indices(word) {
            if self.word_here(lo + i, word) {
                best = Some(lo + i);
            }
        }
        if let Some(s) = best {
            return Some(self.name_span(s, word));
        }
        // Start-positioned locations point at a keyword before the name: look ahead on the line.
        let line_end = text[off.min(text.len())..]
            .find('\n')
            .map_or(text.len(), |i| off + i);
        let ahead = text.get(off..line_end)?;
        ahead
            .match_indices(word)
            .map(|(i, _)| off + i)
            .find(|&s| self.word_here(s, word))
            .map(|s| self.name_span(s, word))
    }

    /// Span of the name in the `nth` top-level (column 0) declaration `<kw> <name>`, optionally
    /// preceded by `pub` / `async`.
    pub fn top_level_decl(&self, kw: &str, name: &str, nth: usize) -> Option<Span> {
        let text = self.ix.text();
        let mut seen = 0;
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            let t = line.trim_end();
            let mut rest = t;
            for prefix in ["pub ", "async "] {
                rest = rest.strip_prefix(prefix).unwrap_or(rest);
            }
            if !line.starts_with(char::is_whitespace) && !self.is_masked(offset) {
                if let Some(after) = rest.strip_prefix(kw).and_then(|r| r.strip_prefix(' ')) {
                    let after = if after.starts_with(name) { after } else { after.strip_prefix("r#").unwrap_or(after) };
                    if after.starts_with(name)
                        && !after[name.len()..].chars().next().is_some_and(is_word)
                    {
                        if seen == nth {
                            let name_off = offset + (t.len() - after.len());
                            return Some(self.name_span(name_off, name));
                        }
                        seen += 1;
                    }
                }
            }
            offset += line.len();
        }
        None
    }

    /// Last resort for text with no usable location (identifiers inside `${..}`): the first whole
    /// word occurrence that sits inside an interpolation or call.
    pub fn first_use(&self, word: &str) -> Option<Span> {
        let text = self.ix.text();
        let mut from = 0;
        while let Some(i) = text[from..].find(word) {
            let s = from + i;
            if self.word_here(s, word) {
                let line_start = text[..s].rfind('\n').map_or(0, |n| n + 1);
                let before = &text[line_start..s];
                let is_decl = before.trim_start().starts_with("fn ") || before.trim_start().starts_with("let ");
                let in_interp = before.contains("${");
                let is_call = text[s + word.len()..].starts_with('(');
                if !is_decl && (in_interp || is_call) {
                    return Some(self.name_span(s, word));
                }
            }
            from = s + word.len();
        }
        None
    }

    /// Last resort for a string literal inside `${..}`, which carries the sub-parser's coordinates: the first
    /// occurrence of `"value"` that sits inside an interpolation on its line.
    pub fn interpolated_string(&self, value: &str) -> Option<Span> {
        let text = self.ix.text();
        let quoted = format!("\"{value}\"");
        let mut from = 0;
        while let Some(i) = text[from..].find(&quoted) {
            let s = from + i;
            let line_start = text[..s].rfind('\n').map_or(0, |n| n + 1);
            let before = &text[line_start..s];
            if before.rfind("${").is_some_and(|open| !before[open..].contains('}')) {
                return Some(self.ix.span(s, s + quoted.len()));
            }
            from = s + quoted.len();
        }
        None
    }

    /// Span of a literal the AST location refers to.
    pub fn literal(&self, loc: &SourceLocation, lit: &Literal) -> Option<Span> {
        let text = self.ix.text();
        let off = self.offset(loc)?;
        for at in [self.ix.skip_ws(off), off] {
            if let Some(end) = literal_end_at(text, at, lit) {
                return Some(self.ix.span(at, end));
            }
        }
        let end = text[..off.min(text.len())].trim_end().len();
        let start = literal_start_before(text, end, lit)?;
        Some(self.ix.span(start, end))
    }
}

/// If `text[at..]` begins with a literal of the same kind and value, return its end offset.
fn literal_end_at(text: &str, at: usize, lit: &Literal) -> Option<usize> {
    let rest = text.get(at..)?;
    match lit {
        Literal::String(s) => {
            let end = string_end(rest)?;
            let inner = &rest[1..end - 1];
            (inner == s || inner.contains('\\') || s.contains('{')).then_some(at + end)
        }
        Literal::Int(n) => {
            let w: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            let digits: String = w.chars().filter(|c| c.is_ascii_digit()).collect();
            (digits == n.to_string() && !w.contains('.')).then_some(at + w.len())
        }
        Literal::Bool(b) => {
            let w = if *b { "true" } else { "false" };
            whole_word_at(text, at, w).then_some(at + w.len())
        }
        Literal::Float(_) => {
            let w: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '_').collect();
            (w.contains('.')).then_some(at + w.len())
        }
        _ => None,
    }
}

/// End (exclusive) of the string literal that starts `rest`, or `None`.
fn string_end(rest: &str) -> Option<usize> {
    let mut chars = rest.char_indices();
    if chars.next()?.1 != '"' {
        return None;
    }
    let mut escaped = false;
    for (i, c) in chars {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some(i + 1),
            _ => {}
        }
    }
    None
}

/// Start of the literal that ends exactly at `end`.
fn literal_start_before(text: &str, end: usize, lit: &Literal) -> Option<usize> {
    let before = &text[..end];
    match lit {
        Literal::String(_) => {
            if !before.ends_with('"') {
                return None;
            }
            // Scan forward over candidate opening quotes on this line; the one whose literal
            // ends at `end` is the start.
            let line_start = before.rfind('\n').map_or(0, |i| i + 1);
            before[line_start..]
                .match_indices('"')
                .map(|(i, _)| line_start + i)
                .find(|&s| string_end(&text[s..]).is_some_and(|e| s + e == end))
        }
        Literal::Int(_) | Literal::Float(_) | Literal::Bool(_) => {
            let n = before.chars().rev().take_while(|c| is_word(*c) || *c == '.').count();
            let start = end - n;
            (n > 0).then_some(start)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_map::Location;

    fn loc(line: usize, column: usize) -> SourceLocation {
        Some(Location { file: "f.wj".into(), line, column })
    }

    #[test]
    fn word_found_at_or_before_location() {
        let ix = SourceIndex::new("f.wj", "let a = count\nprint(a)\n");
        let l = Locator::new(&ix);
        // pre-position: at the word
        let s = l.word(&loc(1, 9), "count").unwrap();
        assert_eq!((s.byte_start, s.byte_end), (8, 13));
        // post-position: start of the next line
        let s = l.word(&loc(2, 1), "count").unwrap();
        assert_eq!((s.byte_start, s.byte_end), (8, 13));
    }

    #[test]
    fn string_literal_found_before_next_token() {
        let src = "let x: int = \"hi\"\nprint(x)\n";
        let ix = SourceIndex::new("f.wj", src);
        let l = Locator::new(&ix);
        let s = l.literal(&loc(2, 1), &Literal::String("hi".into())).unwrap();
        assert_eq!(&src[s.byte_start..s.byte_end], "\"hi\"");
        let s = l.literal(&loc(1, 14), &Literal::String("hi".into())).unwrap();
        assert_eq!(&src[s.byte_start..s.byte_end], "\"hi\"");
    }

    #[test]
    fn a_name_starts_before_its_raw_prefix() {
        for (text, at, start) in [("let r#x", 6, 4), ("let x", 4, 4), ("r#x", 2, 0), ("bar#x", 4, 4), ("x", 0, 0)] {
            assert_eq!(written_start(text.as_bytes(), at), start, "{text}");
        }
        let src = "use a\nfn r#go() {}\n";
        let ix = SourceIndex::new("f.wj", src);
        let s = Locator::new(&ix).top_level_decl("fn", "go", 0).unwrap();
        assert_eq!(&src[s.byte_start..s.byte_end], "r#go");
    }

    #[test]
    fn int_literal_span() {
        let src = "f(1, 42)\n";
        let ix = SourceIndex::new("f.wj", src);
        let l = Locator::new(&ix);
        let s = l.literal(&loc(1, 8), &Literal::Int(42)).unwrap();
        assert_eq!(&src[s.byte_start..s.byte_end], "42");
    }


    #[test]
    fn masks_comments_and_string_text_but_not_interpolation_code() {
        let t = "a // note foo\nb \"foo ${foo + 1} foo\" /* foo */ foo";
        let m = masked_ranges(t);
        let masked = |needle: &str, nth: usize| {
            let at = t.match_indices(needle).nth(nth).unwrap().0;
            m.iter().any(|&(s, e)| at >= s && at < e)
        };
        assert!(masked("foo", 0), "line comment");
        assert!(masked("foo", 1), "string text before the interpolation");
        assert!(!masked("foo", 2), "code inside ${{..}}");
        assert!(masked("foo", 3), "string text after the interpolation");
        assert!(masked("foo", 4), "block comment");
        assert!(!masked("foo", 5), "plain code");
    }

    #[test]
    fn a_quote_or_a_brace_in_a_character_literal_opens_nothing() {
        let t = r#"c == '"' || c == '{' || c == '\'' || c == '\\' || f::<'a, 'b>(c) || "x" == s"#;
        let shown: Vec<&str> = masked_ranges(t).iter().map(|&(s, e)| &t[s..e]).collect();
        assert_eq!(shown, ["\"", "{", "\\'", "\\\\", "x"]);
    }
}
