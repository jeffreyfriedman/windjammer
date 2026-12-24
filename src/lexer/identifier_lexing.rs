use super::{Lexer, Token};

impl Lexer {
    pub(in crate::lexer) fn read_identifier_string(&mut self) -> String {
        let mut ident = String::new();

        while let Some(ch) = self.current_char {
            if ch.is_alphanumeric() || ch == '_' {
                ident.push(ch);
                self.advance();
            } else {
                break;
            }
        }

        ident
    }

    pub(in crate::lexer) fn read_identifier(&mut self) -> Token {
        let ident = self.read_identifier_string();

        // Raw identifier: r#keyword escapes a keyword for use as an identifier
        if ident == "r" && self.current_char == Some('#') {
            if let Some(next) = self.input.get(self.position + 1) {
                if next.is_alphabetic() || *next == '_' {
                    self.advance(); // consume '#'
                    return raw_ident(self.read_identifier_string());
                }
            }
        }

        keyword_or_ident(ident)
    }
}

/// The token of `r#<name>`. The prefix is part of the name only where it does something: before a Rust keyword (`r#type`).
/// Before any other name it means nothing (`r#std` is `std`, `r#thread` is `thread`), so it is dropped here, and a check
/// that compares names never sees two spellings of one name. `crate`, `self`, `super`, `Self` and `_` are no names, and
/// Rust has no raw form of them: refused.
fn raw_ident(name: String) -> Token {
    if matches!(name.as_str(), "crate" | "self" | "super" | "Self" | "_") {
        return Token::Invalid(format!("`r#{name}` is not a name: write `{name}`"));
    }
    if syn::parse_str::<syn::Ident>(&name).is_ok() {
        Token::Ident(name)
    } else {
        Token::Ident(format!("r#{name}"))
    }
}

fn keyword_or_ident(ident: String) -> Token {
    match ident.as_str() {
        "fn" => Token::Fn,
        "let" => Token::Let,
        "mut" => Token::Mut,
        "const" => Token::Const,
        "static" => Token::Static,
        "struct" => Token::Struct,
        "enum" => Token::Enum,
        "trait" => Token::Trait,
        "impl" => Token::Impl,
        "match" => Token::Match,
        "if" => Token::If,
        "else" => Token::Else,
        "for" => Token::For,
        "in" => Token::In,
        "while" => Token::While,
        "loop" => Token::Loop,
        "return" => Token::Return,
        "break" => Token::Break,
        "continue" => Token::Continue,
        "use" => Token::Use,
        "mod" => Token::Mod,
        "extern" => Token::Extern,
        "thread" => Token::Thread,
        "async" => Token::Async,
        "await" => Token::Await,
        "defer" => Token::Defer,
        "pub" => Token::Pub,
        "self" => Token::Self_,
        "Self" => Token::Ident("Self".to_string()), // Capital Self is a type, not keyword
        "unsafe" => Token::Unsafe,
        "as" => Token::As,
        "where" => Token::Where,
        "type" => Token::Type,
        "dyn" => Token::Dyn,
        // Soft keyword: `bound` is only special in `bound Alias = Trait + …` item position.
        "bound" => Token::Ident("bound".to_string()),
        "int" => Token::Int,
        "int32" => Token::Int32,
        "uint" => Token::Uint,
        "float" => Token::Float,
        "bool" => Token::Bool,
        "string" => Token::String,
        "true" => Token::BoolLiteral(true),
        "false" => Token::BoolLiteral(false),
        "_" => Token::Underscore,
        _ => Token::Ident(ident),
    }
}
